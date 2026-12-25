//! H.265 over RTP (RFC 7798): the two real captures in `fixtures/rtp/hevc`
//! through `sdp_track` and the streaming depacketiser, and a packetise /
//! reassemble round trip of `source.hevc` at several MTUs.
#![cfg(feature = "std")]

use broadcast_core::ids::TrackId;
use transmux::pipeline::CodecConfig;
use transmux::rtp::RtpMediaKind;
use transmux::rtp_sdp::sdp_track;
use transmux::{RtpPacketiserStage, RtpStreamDepacketiser, RtpStreamLimits, RtpStreamTrack};

const TRACK: TrackId = TrackId::new(1);
const FRAME_TICKS: i64 = 3600;

struct Capture {
    sdp: String,
    packets: Vec<Vec<u8>>,
}

fn load(prefix: &str) -> Option<Capture> {
    let sdp = String::from_utf8(test_fixtures::require_bytes(
        &format!("rtp/hevc/{prefix}-hevc-bframes.sdp"),
        "hevc_rtp",
    )?)
    .ok()?;
    let dump = test_fixtures::require_bytes(
        &format!("rtp/hevc/{prefix}-hevc-bframes.rtpdump"),
        "hevc_rtp",
    )?;
    let mut packets = Vec::new();
    let mut at = 0;
    while at < dump.len() {
        let len = usize::from(u16::from_be_bytes([dump[at], dump[at + 1]]));
        packets.push(dump[at + 2..at + 2 + len].to_vec());
        at += 2 + len;
    }
    Some(Capture { sdp, packets })
}

fn media_of(sdp: &str) -> broadcast_common::sdp::SdpMedia {
    rtsp_runtime::sdp::SdpDescription::parse(sdp)
        .expect("parse sdp")
        .medias
        .remove(0)
}

fn limits() -> RtpStreamLimits {
    RtpStreamLimits::for_profile(broadcast_core::Profile::Headend)
        .with_max_au_bytes(4 << 20)
        .with_max_reorder_window(256)
        .with_reorder_depth(16)
        .with_max_loss_events(core::num::NonZeroUsize::MAX)
        .with_max_track_wall_skew(core::time::Duration::from_secs(3600))
}

fn depacketise(
    packets: &[Vec<u8>],
    kind: RtpMediaKind,
    config: CodecConfig,
) -> Vec<transmux::Sample> {
    let mut depack = RtpStreamDepacketiser::new(
        vec![RtpStreamTrack::new(
            TRACK,
            kind,
            config,
            transmux::VIDEO_CLOCK_TIMESCALE,
        )],
        limits(),
    );
    let mut out = Vec::new();
    for packet in packets {
        out.extend(depack.push(TRACK, packet).expect("push"));
    }
    out.extend(depack.flush(TRACK).expect("flush"));
    out
}

/// The source's access units as NAL lists (Annex B split, grouped per
/// ITU-T H.265 §7.4.2.4.4: a new picture starts at its first slice).
fn source_access_units() -> Vec<Vec<Vec<u8>>> {
    let Some(bytes) = test_fixtures::require_bytes("rtp/hevc/source.hevc", "hevc_rtp") else {
        return Vec::new();
    };
    let mut nals: Vec<Vec<u8>> = Vec::new();
    let mut starts: Vec<usize> = Vec::new();
    let mut at = 0;
    while at + 3 <= bytes.len() {
        if bytes[at..at + 3] == [0, 0, 1] {
            starts.push(at + 3);
            at += 3;
        } else {
            at += 1;
        }
    }
    for (n, &start) in starts.iter().enumerate() {
        let end = starts.get(n + 1).map_or(bytes.len(), |&next| next - 3);
        let mut end = end;
        while end > start && bytes[end - 1] == 0 {
            end -= 1;
        }
        nals.push(bytes[start..end].to_vec());
    }
    let kind = |nal: &[u8]| (nal[0] >> 1) & 0x3f;
    let mut units: Vec<Vec<Vec<u8>>> = Vec::new();
    let mut current: Vec<Vec<u8>> = Vec::new();
    for nal in nals {
        let t = kind(&nal);
        if t < 32 && current.iter().any(|prev| kind(prev) < 32) {
            units.push(core::mem::take(&mut current));
        }
        current.push(nal);
    }
    if !current.is_empty() {
        units.push(current);
    }
    units
}

fn length_prefixed(nals: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    for nal in nals {
        out.extend_from_slice(&(nal.len() as u32).to_be_bytes());
        out.extend_from_slice(nal);
    }
    out
}

fn sample_nals(sample: &transmux::Sample) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut at = 0;
    while at + 4 <= sample.data.len() {
        let len = u32::from_be_bytes([
            sample.data[at],
            sample.data[at + 1],
            sample.data[at + 2],
            sample.data[at + 3],
        ]) as usize;
        out.push(sample.data[at + 4..at + 4 + len].to_vec());
        at += 4 + len;
    }
    out
}

type NalArray = (bool, u8, Vec<Vec<u8>>);

fn parameter_set_arrays(track: &transmux::SdpTrack) -> Vec<NalArray> {
    let CodecConfig::Hevc { config, .. } = &track.config else {
        panic!("expected an hvcC config");
    };
    config
        .config
        .arrays
        .iter()
        .map(|array| {
            (
                array.array_completeness,
                array.nal_unit_type,
                array.nalus.iter().map(|nal| nal.get().to_vec()).collect(),
            )
        })
        .collect()
}

#[test]
fn both_captures_yield_the_source_hvcc_and_evenly_spaced_presentation_times() {
    let source = source_access_units();
    assert_eq!(source.len(), 75);
    let source_sets = [
        source[0]
            .iter()
            .find(|n| (n[0] >> 1) & 0x3f == 32)
            .expect("VPS")
            .clone(),
        source[0]
            .iter()
            .find(|n| (n[0] >> 1) & 0x3f == 33)
            .expect("SPS")
            .clone(),
        source[0]
            .iter()
            .find(|n| (n[0] >> 1) & 0x3f == 34)
            .expect("PPS")
            .clone(),
    ];
    let mut hvcc_from_each: Vec<Vec<NalArray>> = Vec::new();
    for prefix in ["ffmpeg", "gpac"] {
        let Some(capture) = load(prefix) else { return };
        let media = media_of(&capture.sdp);
        let track = sdp_track(&media).expect("the capture's SDP names a playable track");
        assert_eq!(track.kind, RtpMediaKind::H265);
        assert_eq!(track.clock_rate.get(), 90_000);
        let arrays = parameter_set_arrays(&track);
        let sets: Vec<Vec<u8>> = [32u8, 33, 34]
            .iter()
            .map(|&kind| {
                arrays
                    .iter()
                    .find(|(_, t, _)| *t == kind)
                    .and_then(|(_, _, nals)| nals.first().cloned())
                    .unwrap_or_else(|| panic!("{prefix}: parameter set {kind}"))
            })
            .collect();
        assert_eq!(sets, source_sets, "{prefix}: hvcC sets equal source.hevc");
        hvcc_from_each.push(arrays);
        let samples = depacketise(&capture.packets, track.kind, track.config.clone());
        assert_eq!(samples.len(), 75, "{prefix}: 75 access units");
        let pts: Vec<i64> = samples
            .iter()
            .map(|s| s.timing.expect("timed").pts().expect("pts"))
            .collect();
        let dts: Vec<i64> = samples
            .iter()
            .map(|s| s.timing.expect("timed").dts().expect("dts"))
            .collect();
        assert!(
            dts.windows(2).all(|w| w[0] < w[1]),
            "{prefix}: dts strictly increases"
        );
        assert!(
            dts.iter().zip(&pts).all(|(d, p)| d <= p),
            "{prefix}: dts <= pts"
        );
        let mut sorted = pts.clone();
        sorted.sort_unstable();
        for window in sorted.windows(2) {
            assert_eq!(window[1] - window[0], FRAME_TICKS, "{prefix}: 3600 ticks");
        }
    }
    assert_eq!(hvcc_from_each[0], hvcc_from_each[1], "same hvcC sets");
}

#[test]
fn an_h265_stream_round_trips_through_the_packetiser_at_several_mtus() {
    let Some(capture) = load("ffmpeg") else {
        return;
    };
    let media = media_of(&capture.sdp);
    let track = sdp_track(&media).expect("playable track");
    let CodecConfig::Hevc { config, .. } = &track.config else {
        panic!("expected an hvcC config");
    };
    let source = source_access_units();
    assert_eq!(source.len(), 75);
    for mtu in [200usize, 700, 1400] {
        let mut stage = RtpPacketiserStage::new(mtu)
            .with_ssrc(0x1234_5678)
            .with_stap_a_parameter_sets(false);
        use broadcast_core::stage::{Instant, Stage};
        use transmux::mux_stage::{MuxInput, MuxOutput};
        stage
            .feed(
                MuxInput::Track(Box::new(transmux::TrackSpec::new(
                    TRACK,
                    broadcast_core::timescale::Timescale::try_new(90_000).expect("timescale"),
                    track.config.clone(),
                ))),
                Instant::ZERO,
            )
            .expect("announce");
        let mut packets = Vec::new();
        let drain = |stage: &mut RtpPacketiserStage, packets: &mut Vec<Vec<u8>>| {
            while let Some(MuxOutput::Bytes(bytes)) = stage.poll() {
                packets.push(bytes.to_vec());
            }
        };
        drain(&mut stage, &mut packets);
        for (n, nals) in source.iter().enumerate() {
            let pts = i64::try_from(n).expect("n") * FRAME_TICKS;
            let sample = transmux::Sample::new(
                length_prefixed(nals),
                Some(pts),
                Some(pts),
                Some(u32::try_from(FRAME_TICKS).expect("ticks")),
                false,
            )
            .expect("sample");
            stage
                .feed(
                    MuxInput::Sample {
                        track: TRACK,
                        sample,
                    },
                    Instant::ZERO,
                )
                .expect("feed");
            drain(&mut stage, &mut packets);
        }
        let samples = depacketise(
            &packets,
            RtpMediaKind::H265,
            CodecConfig::Hevc {
                config: config.clone(),
                width: 0,
                height: 0,
            },
        );
        assert_eq!(samples.len(), source.len(), "mtu {mtu}");
        for (n, (sample, want)) in samples.iter().zip(&source).enumerate() {
            assert_eq!(&sample_nals(sample), want, "mtu {mtu}, AU {n}");
        }
    }
}

fn section(lines: &str) -> broadcast_common::sdp::SdpMedia {
    media_of(&format!(
        "v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\nm=video 0 RTP/AVP 96\r\n{lines}"
    ))
}

/// The parameter sets of `source.hevc`, base64 as the captured SDPs state them.
const VPS: &str = "QAEMAf//AWAAAAMAkAAAAwAAAwA/lZQJ";
const SPS: &str = "QgEBAWAAAAMAkAAAAwAAAwA/oAUCAWlllZZJMrwFoCAAAAMAIAAAAwMh";
const PPS: &str = "RAHBcrRiQA==";

fn hevc_section(parameters: &str) -> broadcast_common::sdp::SdpMedia {
    section(&format!(
        "a=rtpmap:96 H265/90000\r\na=fmtp:96 {parameters}\r\n"
    ))
}

fn counts(track: &transmux::SdpTrack) -> Vec<(u8, usize)> {
    parameter_set_arrays(track)
        .iter()
        .map(|(_, kind, nals)| (*kind, nals.len()))
        .collect()
}

#[test]
fn every_sprop_parameter_set_reaches_the_hvcc_and_the_size_is_the_spss() {
    // A second PPS (id 1) and a second VPS that differ from the first.
    let track = sdp_track(&hevc_section(&format!(
        "sprop-vps={VPS},QAEcAf//; SPROP-SPS={SPS} ;sprop-pps={PPS},RAFgcrRiQA=="
    )))
    .expect("playable");
    assert_eq!(counts(&track), [(32, 2), (33, 1), (34, 2)]);
    let pps = &parameter_set_arrays(&track)[2].2;
    assert_eq!(pps[0], [0x44, 0x01, 0xC1, 0x72, 0xB4, 0x62, 0x40]);
    assert_eq!(pps[1], [0x44, 0x01, 0x60, 0x72, 0xB4, 0x62, 0x40]);
    let CodecConfig::Hevc { width, height, .. } = track.config else {
        panic!("expected an hvcC config");
    };
    assert_eq!((width, height), (640, 360));
}

/// The rendered section is `a=fmtp:96 sprop-vps=…` with every set under its own
/// name, and reads back to the same record.
#[test]
fn a_rendered_h265_section_states_each_set_under_its_own_name() {
    let track = sdp_track(&hevc_section(&format!(
        "sprop-vps={VPS}; sprop-sps={SPS}; sprop-pps={PPS},RAFgcrRiQA=="
    )))
    .expect("playable");
    let spec = |config| {
        transmux::TrackSpec::new(
            TRACK,
            broadcast_core::timescale::Timescale::try_new(90_000).expect("timescale"),
            config,
        )
    };
    let media = transmux::sdp_media(&spec(track.config.clone()), 96).expect("section");
    assert_eq!(
        media.attribute_values("fmtp").collect::<Vec<_>>(),
        [format!(
            "96 sprop-vps={VPS}; sprop-sps={SPS}; sprop-pps={PPS},RAFgcrRiQA=="
        )]
    );
    assert_eq!(sdp_track(&media).expect("reads back").config, track.config);
    let pending = sdp_track(&section("a=rtpmap:96 H265/90000\r\n")).expect("playable");
    let media = transmux::sdp_media(&spec(pending.config), 96).expect("section");
    assert_eq!(media.attribute_values("fmtp").count(), 0);
}

/// Decoding order numbers and multi-stream transmission are refused by name;
/// the values that mean "not used" (RFC 7798 §7.1) are played.
#[test]
fn an_h265_section_in_a_mode_that_is_not_read_is_refused_by_name() {
    use transmux::{UnsupportedRtpMode, unsupported_rtp_mode};
    let sets = format!("sprop-vps={VPS}; sprop-sps={SPS}; sprop-pps={PPS}");
    for (parameters, mode) in [
        (
            "sprop-max-don-diff=1",
            UnsupportedRtpMode::H265DecodingOrder,
        ),
        (
            "sprop-max-don-diff=32767",
            UnsupportedRtpMode::H265DecodingOrder,
        ),
        (
            "Sprop-Max-Don-Diff=x",
            UnsupportedRtpMode::H265DecodingOrder,
        ),
        ("tx-mode=MRST", UnsupportedRtpMode::H265MultiStream),
        ("tx-mode=mrmt", UnsupportedRtpMode::H265MultiStream),
    ] {
        for body in [format!("{parameters}; {sets}"), parameters.to_string()] {
            let media = hevc_section(&body);
            assert_eq!(sdp_track(&media), None, "{body}");
            assert_eq!(unsupported_rtp_mode(&media), Some(mode), "{body}");
        }
    }
    for parameters in ["sprop-max-don-diff=0", "tx-mode=SRST", "tx-mode=srst"] {
        let media = hevc_section(&format!("{parameters}; {sets}"));
        assert!(sdp_track(&media).is_some(), "{parameters}");
        assert_eq!(unsupported_rtp_mode(&media), None, "{parameters}");
    }
    let other = section("a=rtpmap:96 MPV/90000\r\na=fmtp:96 tx-mode=MRST\r\n");
    assert_eq!(unsupported_rtp_mode(&other), None, "another codec");
    let h264 = section("a=rtpmap:96 H264/90000\r\na=fmtp:96 sprop-max-don-diff=1\r\n");
    assert!(sdp_track(&h264).is_some(), "an H.265 parameter on H.264");
}

/// Without `sprop-sps` the record is empty and its size unknown until an access
/// unit with all three sets completes it; the result is the out-of-band record.
#[test]
fn an_sdp_without_parameter_sets_is_completed_in_band() {
    let source = source_access_units();
    let Some(first) = source.first() else { return };
    let sample = |nals: &[Vec<u8>]| {
        transmux::Sample::new(length_prefixed(nals), Some(0), Some(0), Some(1), true)
            .expect("sample")
    };
    let out_of_band = sdp_track(&hevc_section(&format!(
        "sprop-vps={VPS}; sprop-sps={SPS}; sprop-pps={PPS}"
    )))
    .expect("playable")
    .config;
    let sets = |config: &CodecConfig| {
        let CodecConfig::Hevc { config, .. } = config else {
            panic!("expected an hvcC config");
        };
        config
            .config
            .arrays
            .iter()
            .filter(|array| array.nal_unit_type != 39)
            .cloned()
            .collect::<Vec<_>>()
    };
    for (lines, size) in [
        ("a=rtpmap:96 H265/90000\r\n".to_string(), (0, 0)),
        (
            "a=rtpmap:96 H265/90000\r\na=fmtp:96 profile-id=1\r\n".to_string(),
            (0, 0),
        ),
        (
            format!("a=rtpmap:96 H265/90000\r\na=fmtp:96 sprop-sps={SPS}\r\n"),
            (640, 360),
        ),
    ] {
        let mut config = sdp_track(&section(&lines)).expect("playable").config;
        let CodecConfig::Hevc { width, height, .. } = &config else {
            panic!("expected an hvcC config");
        };
        assert_eq!((*width, *height), size, "{lines}");
        assert!(!transmux::video_config_is_complete(&config), "{lines}");
        assert!(
            !transmux::complete_hevc_config(&mut config, &sample(&source[1])),
            "{lines}: a unit without parameter sets"
        );
        let without_vps: Vec<Vec<u8>> = first
            .iter()
            .filter(|nal| (nal[0] >> 1) & 0x3f != 32)
            .cloned()
            .collect();
        assert!(!transmux::complete_hevc_config(
            &mut config,
            &sample(&without_vps)
        ));
        assert!(transmux::complete_hevc_config(&mut config, &sample(first)));
        assert!(transmux::video_config_is_complete(&config));
        assert_eq!(sets(&config), sets(&out_of_band), "{lines}");
        let CodecConfig::Hevc { width, height, .. } = &config else {
            panic!("expected an hvcC config");
        };
        assert_eq!((*width, *height), (640, 360), "{lines}");
    }
}

fn rtp(seq: u16, ts: u32, marker: bool, payload: &[u8]) -> Vec<u8> {
    let mut packet = vec![0x80, if marker { 0xE0 } else { 0x60 }];
    packet.extend_from_slice(&seq.to_be_bytes());
    packet.extend_from_slice(&ts.to_be_bytes());
    packet.extend_from_slice(&[0; 4]);
    packet.extend_from_slice(payload);
    packet
}

/// One frame has no following timestamp to measure, so its duration is the
/// period the SPS declares: 1 / 25 s, 3600 ticks.
#[test]
fn a_one_frame_stream_is_delivered_with_the_declared_frame_period() {
    let Some(capture) = load("ffmpeg") else {
        return;
    };
    let track = sdp_track(&media_of(&capture.sdp)).expect("playable track");
    let end = capture
        .packets
        .iter()
        .position(|p| p[1] & 0x80 != 0)
        .expect("a marker");
    let samples = depacketise(&capture.packets[..=end], track.kind, track.config);
    assert_eq!(samples.len(), 1);
    let timing = samples[0].timing.expect("timed");
    assert_eq!(timing.duration(), Some(3600));
    assert!(samples[0].flags.is_sync);
}

/// A malformed packet inside a picture of three slices costs that picture, is
/// reported, and leaves its neighbours whole.
#[test]
fn a_malformed_packet_costs_its_picture_and_is_reported() {
    let config = sdp_track(&section("a=rtpmap:96 H265/90000\r\n"))
        .expect("playable")
        .config;
    let slice =
        |picture: u8, slice: u8| vec![0x02, 0x01, u8::from(slice == 0) << 7 | picture, slice];
    let mut packets = Vec::new();
    for picture in 0..4u8 {
        for n in 0..3u8 {
            let seq = u16::from(picture) * 3 + u16::from(n);
            packets.push(rtp(
                seq,
                u32::from(picture) * 3600,
                n == 2,
                &slice(picture, n),
            ));
        }
    }
    packets[4] = rtp(4, 3600, false, &[0x62, 0x01, 0xC1, 9]);
    let mut depack = RtpStreamDepacketiser::new(
        vec![RtpStreamTrack::new(
            TRACK,
            RtpMediaKind::H265,
            config,
            transmux::VIDEO_CLOCK_TIMESCALE,
        )],
        limits(),
    );
    let mut samples = Vec::new();
    for packet in &packets {
        samples.extend(depack.push(TRACK, packet).expect("push"));
    }
    samples.extend(depack.flush(TRACK).expect("flush"));
    let nals: Vec<Vec<Vec<u8>>> = samples.iter().map(sample_nals).collect();
    let whole = |picture: u8| (0..3).map(|n| slice(picture, n)).collect::<Vec<_>>();
    assert_eq!(nals, [whole(0), whole(2), whole(3)]);
    let mut events = Vec::new();
    while let Some(event) = depack.poll_loss_event() {
        events.push(event);
    }
    assert_eq!(
        events,
        [
            transmux::RtpLossEvent::DamagedAccessUnit { track_id: TRACK },
            transmux::RtpLossEvent::DroppedAccessUnit {
                track_id: TRACK,
                pts: 3600
            },
        ]
    );
}

/// A sender may state some sets and send the others in band: the SPS of the SDP
/// joins the VPS and PPS of the access unit.
#[test]
fn a_stated_sps_is_completed_by_the_in_band_vps_and_pps() {
    let source = source_access_units();
    let Some(first) = source.first() else { return };
    let mut config = sdp_track(&hevc_section(&format!("sprop-sps={SPS}")))
        .expect("playable")
        .config;
    let without_sps: Vec<Vec<u8>> = first
        .iter()
        .filter(|nal| (nal[0] >> 1) & 0x3f != 33)
        .cloned()
        .collect();
    let sample = transmux::Sample::new(
        length_prefixed(&without_sps),
        Some(0),
        Some(0),
        Some(1),
        true,
    )
    .expect("sample");
    assert!(transmux::complete_hevc_config(&mut config, &sample));
    let CodecConfig::Hevc { config, .. } = config else {
        panic!("expected an hvcC config");
    };
    let kinds: Vec<u8> = config
        .config
        .arrays
        .iter()
        .map(|array| array.nal_unit_type)
        .collect();
    assert_eq!(kinds, [32, 33, 34]);
}

/// Timing depends on the timestamps, not on which video codec they carry: the
/// same picture timestamps through an H.264 and an H.265 track give the same
/// decode and presentation times and durations.
#[test]
fn h264_and_h265_pictures_with_the_same_timestamps_get_the_same_timing() {
    let track = |encoding: &str| {
        sdp_track(&section(&format!("a=rtpmap:96 {encoding}/90000\r\n"))).expect("playable")
    };
    for timestamps in [
        &[0u32, 3000, 6000, 9000][..],
        &[0, 3000, 90_000, 93_000],
        &[
            0, 9000, 3000, 6000, 18_000, 12_000, 15_000, 27_000, 21_000, 24_000,
        ],
        &[0, 12_000, 6000, 3000, 9000, 24_000, 18_000, 15_000, 21_000],
        &[0, 3000],
        &[3000, 3000, 6000],
        &[3000, 3000],
        &[9000, 3000],
        &[9000, 3000, 3000],
        &[3000, 9000, 6000],
        &[0, 9000, 9000, 3000],
        &[0],
    ] {
        let timings = |encoding: &str, nal: &[u8]| {
            let track = track(encoding);
            let packets: Vec<Vec<u8>> = timestamps
                .iter()
                .enumerate()
                .map(|(n, &ts)| rtp(n as u16, ts, true, nal))
                .collect();
            depacketise(&packets, track.kind, track.config)
                .iter()
                .map(|sample| sample.timing)
                .collect::<Vec<_>>()
        };
        let h264 = timings("H264", &[0x41, 0x9A, 0x01]);
        let h265 = timings("H265", &[0x02, 0x01, 0x80]);
        assert_eq!(h264, h265, "{timestamps:?}");
        if timestamps.len() > 1 {
            assert_eq!(h265.len(), timestamps.len(), "{timestamps:?}");
        }
    }
}

#[test]
fn a_record_that_waits_for_its_parameter_sets_claims_no_profile_or_level() {
    let pending = sdp_track(&section("a=rtpmap:96 H265/90000\r\n")).expect("playable");
    let CodecConfig::Hevc { config, .. } = pending.config else {
        panic!("expected an hvcC config");
    };
    let record = &config.config;
    assert!(record.arrays.is_empty());
    assert_eq!(
        (
            record.general_profile_idc,
            record.general_level_idc,
            record.num_temporal_layers
        ),
        (0, 0, 0)
    );
}

/// Without parameter sets in the SDP the reorder depth and frame period come
/// from the in-band SPS: from its access unit on, the timing is the one the
/// SDP's own sets give, also when the stream is joined long before it.
#[test]
fn in_band_parameter_sets_give_the_same_timing_as_the_sdps() {
    let Some(capture) = load("ffmpeg") else {
        return;
    };
    let stated = sdp_track(&media_of(&capture.sdp)).expect("playable").config;
    let pending = sdp_track(&section("a=rtpmap:96 H265/90000\r\n"))
        .expect("playable")
        .config;
    let times = |packets: &[Vec<u8>], config: &CodecConfig| {
        depacketise(packets, RtpMediaKind::H265, config.clone())
            .iter()
            .map(|s| {
                let timing = s.timing.expect("timed");
                (timing.dts().expect("dts"), timing.pts().expect("pts"))
            })
            .collect::<Vec<_>>()
    };
    let valid = |times: &[(i64, i64)]| {
        times.windows(2).all(|w| w[0].0 < w[1].0) && times.iter().all(|(d, p)| d <= p)
    };
    let want = times(&capture.packets, &stated);
    assert!(valid(&want));
    assert_eq!(times(&capture.packets, &pending), want);

    let units: Vec<usize> = std::iter::once(0)
        .chain(
            capture
                .packets
                .iter()
                .enumerate()
                .filter(|(_, p)| p[1] & 0x80 != 0)
                .map(|(n, _)| n + 1),
        )
        .collect();
    // The second IRAP is access unit 24, so these joins see 23, 12 and 3
    // units before the sets arrive; those cannot be decoded and keep the depth
    // their own timestamps show.
    for joined_at in [1, 12, 21] {
        let packets = &capture.packets[units[joined_at]..];
        let got = times(packets, &pending);
        assert!(got.windows(2).all(|w| w[0].0 < w[1].0), "{got:?}");
        assert!(
            valid(&got[24 - joined_at..]),
            "joined at {joined_at}: {got:?}"
        );
        assert_eq!(got.len(), 75 - joined_at);
        let settled = 24 - joined_at + 8;
        assert_eq!(got[settled..], want[24 + 8..], "joined at {joined_at}");
    }

    let one = &capture.packets[..units[1]];
    assert_eq!(times(one, &pending), times(one, &stated));
    assert_eq!(times(one, &pending).len(), 1);
}

/// One access unit of tens of thousands of distinct tiny SPS NALs in
/// aggregation packets, with no parameter set stated, neither completes the
/// configuration nor costs more than reading each NAL once.
#[test]
fn a_flood_of_distinct_sps_nals_in_one_unit_is_bounded_work() {
    let config = sdp_track(&section("a=rtpmap:96 H265/90000\r\n"))
        .expect("playable")
        .config;
    let mut packets = Vec::new();
    let mut seq = 0u16;
    let mut nal_count = 0u32;
    for _ in 0..10 {
        let mut payload = vec![0x60, 0x01];
        for _ in 0..8000 {
            let tail = nal_count.to_be_bytes();
            let nal = [0x42, 0x01, tail[1], tail[2], tail[3]];
            payload.extend_from_slice(&(nal.len() as u16).to_be_bytes());
            payload.extend_from_slice(&nal);
            nal_count += 1;
        }
        packets.push(rtp(seq, 0, false, &payload));
        seq += 1;
    }
    packets.push(rtp(seq, 0, true, &[0x02, 0x01, 0xAA]));
    packets.push(rtp(seq + 1, 3600, true, &[0x02, 0x01, 0xBB]));
    let samples = depacketise(&packets, RtpMediaKind::H265, config.clone());
    assert_eq!(samples.len(), 2);
    assert!(samples[0].data.len() > 500_000, "{}", samples[0].data.len());
    let mut config = config;
    assert!(!transmux::complete_hevc_config(&mut config, &samples[0]));
}

/// A section that states the VPS and PPS and sends only the SPS in band plays: the stated sets
/// are kept for the in-band SPS to complete.
#[test]
fn stated_vps_and_pps_are_completed_by_the_in_band_sps() {
    let source = source_access_units();
    let Some(first) = source.first() else { return };
    let mut config = sdp_track(&hevc_section(&format!("sprop-vps={VPS}; sprop-pps={PPS}")))
        .expect("playable")
        .config;
    assert!(!transmux::video_config_is_complete(&config));
    let only_sps: Vec<Vec<u8>> = first
        .iter()
        .filter(|nal| (nal[0] >> 1) & 0x3f == 33)
        .cloned()
        .collect();
    assert_eq!(only_sps.len(), 1);
    let sample = transmux::Sample::new(length_prefixed(&only_sps), Some(0), Some(0), Some(1), true)
        .expect("sample");
    assert!(transmux::complete_hevc_config(&mut config, &sample));
    let out_of_band = sdp_track(&hevc_section(&format!(
        "sprop-vps={VPS}; sprop-sps={SPS}; sprop-pps={PPS}"
    )))
    .expect("playable")
    .config;
    let CodecConfig::Hevc {
        config: got,
        width,
        height,
    } = config
    else {
        panic!("expected an hvcC config");
    };
    let CodecConfig::Hevc { config: want, .. } = out_of_band else {
        panic!("expected an hvcC config");
    };
    let sets = |record: &isobmff::hevc_config::HEVCConfigurationBox| {
        record
            .config
            .arrays
            .iter()
            .map(|array| (array.nal_unit_type, array.nalus.clone()))
            .collect::<Vec<_>>()
    };
    assert_eq!(sets(&got), sets(&want));
    assert_eq!((width, height), (640, 360));
}

/// A configuration set after construction that lacks the parameter sets sends the track back to
/// learning them in band: the timing is the one a track built without them gets.
#[test]
fn a_track_given_an_incomplete_configuration_learns_the_sets_in_band() {
    let Some(capture) = load("ffmpeg") else {
        return;
    };
    let stated = sdp_track(&media_of(&capture.sdp)).expect("playable").config;
    let pending = sdp_track(&section("a=rtpmap:96 H265/90000\r\n"))
        .expect("playable")
        .config;
    let times = |depack: &mut RtpStreamDepacketiser| {
        let mut out = Vec::new();
        for packet in &capture.packets {
            out.extend(depack.push(TRACK, packet).expect("push"));
        }
        out.extend(depack.flush(TRACK).expect("flush"));
        out.iter()
            .map(|s| s.timing.expect("timed"))
            .map(|t| (t.dts(), t.pts()))
            .collect::<Vec<_>>()
    };
    let track = |config: CodecConfig| {
        RtpStreamDepacketiser::new(
            vec![RtpStreamTrack::new(
                TRACK,
                RtpMediaKind::H265,
                config,
                transmux::VIDEO_CLOCK_TIMESCALE,
            )],
            limits(),
        )
    };
    let want = times(&mut track(pending.clone()));
    let mut reset = track(stated);
    reset.set_track_config(TRACK, pending);
    assert_eq!(times(&mut reset), want);
}
