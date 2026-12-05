//! Every `for_profile` preset is enumerated here, and every media unit cap
//! is equal across profiles and at least `UNIT_BYTES_4K` (#4809).

use broadcast_core::Profile;
use std::process::Command;

const COVERED: &[&str] = &[
    "AddressBounds",
    "Amf0Limits",
    "ArqBounds",
    "AudioFollowerLimits",
    "AuthBounds",
    "AuthLimits",
    "CacheLimits",
    "ChannelCapacities",
    "ChunkLimits",
    "ClientBounds",
    "ClientLimits",
    "Config",
    "ConformanceMonitor",
    "ControllerConfig",
    "DashBounds",
    "DashTimings",
    "DashifIngestLimits",
    "DigestLimits",
    "EitCollector",
    "EngineBounds",
    "EpgLimits",
    "EpgStore",
    "FileStreamLimits",
    "FlattenLimits",
    "FlvDemuxLimits",
    "GpmfLimits",
    "HandshakeConfig",
    "HeldLimits",
    "HlsOriginConfig",
    "IngestConfig",
    "InterleaveLimits",
    "IoConfig",
    "JitterConfig",
    "Limits",
    "LinkCadence",
    "ListenerLimits",
    "MediaTransportBounds",
    "MetricsServerConfig",
    "PcrLimits",
    "PendingLimits",
    "PlayoutLeads",
    "PolicyConfig",
    "PsDemuxLimits",
    "PsLimits",
    "QueueLimits",
    "PublishQueueLimits",
    "PullLimits",
    "RawLimits",
    "ReassemblerLimits",
    "ReceiverBounds",
    "ReconnectPolicy",
    "RemuxLimits",
    "RetentionLimits",
    "RetryBounds",
    "RetrySchedule",
    "RtmpClientConfig",
    "RtmpPlayBounds",
    "RtmpServerConfig",
    "RtpStreamLimits",
    "RtspLimits",
    "SectionSetCollector",
    "SegmenterLimits",
    "SenderBounds",
    "ServerLimits",
    "ServiceListLimits",
    "SessionLimits",
    "SessionTimings",
    "SiDemuxConfig",
    "SiMuxLimits",
    "SignallingLimits",
    "SmoothLimits",
    "Source",
    "SourceTuning",
    "SrtTimings",
    "TimelineJumpConfig",
    "Timeouts",
    "TrackerLimits",
    "TrunkLimits",
    "TsDemuxLimits",
    "TsHlsTimings",
    "TsHttpBounds",
    "TsHttpTimings",
    "TsSessionLimits",
    "TtmlLimits",
    "UdpReorderLimits",
    "WatchLimits",
    "XmlLimits",
];

fn expect(name: &str, values: [usize; 4], floor: bool) {
    assert!(
        values.iter().all(|value| value == &values[0]),
        "{name} differs by profile: {values:?}"
    );
    if floor {
        assert!(
            values.iter().all(|value| value >= &broadcast_core::units::UNIT_BYTES_4K),
            "{name} below the 4K floor: {values:?}"
        );
    }
}

fn matroska_config() -> transmux::matroska_demux::MatroskaDemuxConfig {
    transmux::matroska_demux::MatroskaDemuxConfig::new(
        test_harness::collect::matroska_limits(),
        0,
        0,
    )
}

fn media(name: &str, value: impl Fn(Profile) -> usize) {
    expect(name, Profile::ALL.map(value), true);
}

fn non_media(name: &str, value: impl Fn(Profile) -> usize) {
    expect(name, Profile::ALL.map(value), false);
}

#[test]
fn every_for_profile_type_is_covered() {
    let out = Command::new("git")
        .args(["grep", "-n", "fn for_profile", "--", "*.rs"])
        .output()
        .expect("git grep");
    assert!(out.status.success(), "git grep failed");
    let listing = String::from_utf8(out.stdout).expect("git grep text");
    let mut files: Vec<_> = listing
        .lines()
        .filter_map(|line| line.split_once(':'))
        .map(|(file, _)| file.to_string())
        .filter(|file| file.contains("/src/") && !file.contains("workspace-guards"))
        .collect();
    files.sort();
    files.dedup();
    let mut found: Vec<String> = Vec::new();
    for file in files {
        let source = std::fs::read_to_string(&file).expect("source");
        let bytes = source.as_bytes();
        for (at, _) in source.match_indices("impl ") {
            let rest = &source[at + 5..];
            let name: String = rest
                .chars()
                .take_while(|ch| ch.is_ascii_alphanumeric() || *ch == '_')
                .collect();
            if name.is_empty() || !name.chars().next().is_some_and(|ch| ch.is_ascii_uppercase()) {
                continue;
            }
            let Some(open) = source[at..].find('{') else { continue };
            let mut depth = 0usize;
            let mut end = at + open;
            while end < bytes.len() {
                if bytes[end] == b'{' { depth += 1; }
                if bytes[end] == b'}' {
                    depth -= 1;
                    if depth == 0 { break; }
                }
                end += 1;
            }
            if source[at + open..end].contains("fn for_profile(") && !found.contains(&name) {
                found.push(name);
            }
        }
    }
    for name in &found {
        assert!(COVERED.contains(&name.as_str()), "uncovered preset type {name}");
    }
}

#[test]
fn every_public_for_profile_preset_builds() {
    let profile = Profile::Embedded;
    let _ = broadcast_auth::AuthLimits::for_profile(profile);
    let _ = broadcast_auth::DigestLimits::for_profile(profile);
    let _ = broadcast_common::xml_chars::XmlLimits::for_profile(profile);
    let _ = broadcast_dash::limits::Limits::for_profile(profile);
    let _ = broadcast_hls::limits::Limits::for_profile(profile);
    let _ = broadcast_smooth::SmoothLimits::for_profile(profile);
    let _ = broadcast_client::bounds::SessionLimits::for_profile(profile);
    let _ = dash_runtime::client::DashBounds::for_profile(profile);
    let _ = dash_runtime::ingest::DashifIngestLimits::for_profile(profile);
    let _ = dvr_runtime::fs::CacheLimits::for_profile(profile);
    let _ = isobmff::Limits::for_profile(profile);
    let _ = rtsp_runtime::RtspLimits::for_profile(profile);
    let _ = ssai_runtime::SessionLimits::for_profile(profile);
    let _ = transmux::TsDemuxLimits::for_profile(profile);
    let _ = transmux::PsDemuxLimits::for_profile(profile);
    let _ = transmux::RtpStreamLimits::for_profile(profile);
    let _ = transmux::segmenter::PendingLimits::for_profile(profile);
    let _ = transmux::mux_stage::InterleaveLimits::for_profile(profile);
    let _ = media_plane::segmenter::program::SegmenterLimits::for_profile(profile);
    let _ = media_plane::file_stream::FileStreamLimits::for_profile(
        profile,
        matroska_config(),
    );
}

#[test]
fn media_and_non_media_caps_follow_the_rule() {
    non_media("xml document", |p| broadcast_common::xml_chars::XmlLimits::for_profile(p).max_bytes);
    non_media("xml attribute", |p| broadcast_common::xml_chars::XmlLimits::for_profile(p).max_attribute_bytes);
    non_media("dash document", |p| broadcast_dash::limits::Limits::for_profile(p).max_bytes);
    non_media("dash attribute", |p| broadcast_dash::limits::Limits::for_profile(p).max_attribute_bytes);
    non_media("hls playlist", |p| broadcast_hls::limits::Limits::for_profile(p).max_playlist_bytes);
    media("hls segment", |p| broadcast_hls::limits::Limits::for_profile(p).max_segment_bytes);
    non_media("auth cookie", |p| broadcast_auth::AuthLimits::for_profile(p).max_cookie_bytes);
    non_media("auth path", |p| broadcast_auth::AuthLimits::for_profile(p).max_path_bytes);
    non_media("auth header", |p| broadcast_auth::AuthLimits::for_profile(p).max_header_bytes);
    non_media("rtsp head", |p| rtsp_runtime::RtspLimits::for_profile(p).max_head_bytes);
    non_media("rtsp message", |p| rtsp_runtime::RtspLimits::for_profile(p).max_message_bytes);
    non_media("rtsp inbound", |p| rtsp_runtime::RtspLimits::for_profile(p).max_inbound_bytes);
    non_media("archive playlist", |p| dvr_runtime::fs::CacheLimits::for_profile(p).playlist.max_playlist_bytes);
    media("file start window", |p| media_plane::file_stream::FileStreamLimits::for_profile(p, matroska_config()).start_window_bytes);
    media("idr hold", |p| media_plane::segmenter::program::SegmenterLimits::for_profile(p).idr_hold_max_bytes);
    media("moov", |p| isobmff::Limits::for_profile(p).max_moov_bytes as usize);
    media("sample", |p| isobmff::Limits::for_profile(p).max_sample_bytes as usize);
    media("fragment", |p| isobmff::Limits::for_profile(p).max_fragment_bytes as usize);
    non_media("metadata item", |p| isobmff::Limits::for_profile(p).max_metadata_item_bytes as usize);
    media("ts pes unit", |p| transmux::TsDemuxLimits::for_profile(p).max_pes_unit_bytes.get());
    media("ts unattributed", |p| transmux::TsDemuxLimits::for_profile(p).max_unattributed_bytes);
    media("ps unit", |p| transmux::PsDemuxLimits::for_profile(p).max_unit_bytes);
    media("rtp access unit", |p| transmux::RtpStreamLimits::for_profile(p).max_au_bytes);
    media("pending un-cut segment", |p| transmux::segmenter::PendingLimits::for_profile(p).max_bytes.get());
    media("interleave held media", |p| transmux::mux_stage::InterleaveLimits::for_profile(p).max_held_bytes.get());
    media("dash ingest object", |p| dash_runtime::ingest::DashifIngestLimits::for_profile(p).max_buffered_object_bytes);
    non_media("ssai decision", |p| ssai_runtime::SessionLimits::for_profile(p).max_decision_text_bytes);
    non_media("client manifest", |p| broadcast_client::bounds::SessionLimits::for_profile(p).max_manifest_bytes);
    non_media("smooth codec data", |p| broadcast_smooth::SmoothLimits::for_profile(p).max_codec_private_data_hex_len);
    non_media("dash utc body", |p| dash_runtime::client::DashBounds::for_profile(p).utc_max_body_bytes);
    media("carousel module", |p| dvb_si::carousel::ReassemblerLimits::for_profile(p).max_module_size as usize);
    assert_eq!(isobmff::Limits::for_profile(Profile::Embedded).max_moov_bytes, 256 * broadcast_core::units::MIB);
    assert_eq!(broadcast_common::xml_chars::XmlLimits::for_profile(Profile::Embedded).max_bytes, 128 << 20);
    assert_eq!(isobmff::Limits::for_profile(Profile::Embedded).max_carried_box_bytes, 0);
}

#[test]
fn the_guard_catches_a_planted_profile_difference() {
    let result = std::panic::catch_unwind(|| {
        expect("planted", [64usize, 64, 128, 64], true);
    });
    assert!(result.is_err(), "a per-profile difference must fail the guard");
}
