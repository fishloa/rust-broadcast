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
