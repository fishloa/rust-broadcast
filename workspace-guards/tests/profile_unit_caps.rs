//! Every `for_profile` preset in the workspace is called here, every media
//! unit cap is equal across the four profiles and at least `UNIT_BYTES_4K`, and
//! every equalised non-media cap is equal across them (#4809).

use broadcast_core::Profile;
use broadcast_core::units::UNIT_BYTES_4K;
use std::collections::BTreeSet;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

trait Bytes {
    fn bytes(&self) -> u64;
}

impl Bytes for usize {
    fn bytes(&self) -> u64 {
        u64::try_from(*self).expect("usize fits u64")
    }
}

impl Bytes for u64 {
    fn bytes(&self) -> u64 {
        *self
    }
}

impl Bytes for u32 {
    fn bytes(&self) -> u64 {
        u64::from(*self)
    }
}

impl Bytes for NonZeroUsize {
    fn bytes(&self) -> u64 {
        self.get().bytes()
    }
}

fn floor() -> u64 {
    UNIT_BYTES_4K.bytes()
}

#[derive(Default)]
struct Run {
    called: BTreeSet<String>,
    faults: Vec<String>,
}

impl Run {
    fn all<T>(&mut self, make: impl Fn(Profile) -> T) -> [T; 4] {
        self.called
            .insert(strip_generics(std::any::type_name::<T>()));
        Profile::ALL.map(make)
    }

    fn media<T, B: Bytes>(&mut self, name: &str, presets: &[T; 4], field: impl Fn(&T) -> B) {
        media(&mut self.faults, name, presets, field);
    }

    fn non_media<T, B: Bytes>(&mut self, name: &str, presets: &[T; 4], field: impl Fn(&T) -> B) {
        non_media(&mut self.faults, name, presets, field);
    }

    fn non_decreasing<T, B: Bytes>(
        &mut self,
        name: &str,
        presets: &[T; 4],
        field: impl Fn(&T) -> B,
    ) {
        non_decreasing(&mut self.faults, name, presets, field);
    }

    fn at_least_a_unit<T, B: Bytes>(
        &mut self,
        name: &str,
        presets: &[T; 4],
        field: impl Fn(&T) -> B,
    ) {
        at_least_a_unit(&mut self.faults, name, presets, field);
    }
}

fn values<T, B: Bytes>(presets: &[T; 4], field: impl Fn(&T) -> B) -> [u64; 4] {
    [0, 1, 2, 3].map(|i| field(&presets[i]).bytes())
}

fn non_media<T, B: Bytes>(
    faults: &mut Vec<String>,
    name: &str,
    presets: &[T; 4],
    field: impl Fn(&T) -> B,
) {
    let values = values(presets, field);
    if values.iter().any(|value| *value != values[0]) {
        faults.push(format!("{name} differs by profile: {values:?}"));
    }
}

fn non_decreasing<T, B: Bytes>(
    faults: &mut Vec<String>,
    name: &str,
    presets: &[T; 4],
    field: impl Fn(&T) -> B,
) {
    let values = values(presets, field);
    if values.windows(2).any(|w| w[1] < w[0]) {
        faults.push(format!("{name} decreases as the profile grows: {values:?}"));
    }
}

fn at_least_a_unit<T, B: Bytes>(
    faults: &mut Vec<String>,
    name: &str,
    presets: &[T; 4],
    field: impl Fn(&T) -> B,
) {
    let values = values(presets, field);
    if values.iter().any(|value| *value < floor()) {
        faults.push(format!("{name} below the 4K unit ceiling: {values:?}"));
    }
}

fn media<T, B: Bytes>(
    faults: &mut Vec<String>,
    name: &str,
    presets: &[T; 4],
    field: impl Fn(&T) -> B,
) {
    non_media(faults, name, presets, &field);
    at_least_a_unit(faults, name, presets, &field);
}

fn strip_generics(name: &str) -> String {
    name.split('<').next().unwrap_or(name).to_string()
}

fn trunk(profile: Profile) -> Arc<media_plane::Trunk> {
    media_plane::Trunk::new(media_plane::trunk::TrunkConfig::new(
        media_plane::trunk::TrunkLimits::for_profile(profile),
    ))
}

type CapField = fn(&broadcast_cpix::Limits) -> usize;

fn check_wire_and_manifest_crates(run: &mut Run) {
    let auth = run.all(broadcast_auth::AuthLimits::for_profile);
    run.non_media("AuthLimits::max_cookie_bytes", &auth, |l| {
        l.max_cookie_bytes
    });
    run.non_media("AuthLimits::max_path_bytes", &auth, |l| l.max_path_bytes);
    run.non_media("AuthLimits::max_header_bytes", &auth, |l| {
        l.max_header_bytes
    });
    run.all(broadcast_auth::DigestLimits::for_profile);

    let xml = run.all(broadcast_common::xml_chars::XmlLimits::for_profile);
    run.non_media("XmlLimits::max_bytes", &xml, |l| l.max_bytes);
    run.non_media("XmlLimits::max_attribute_bytes", &xml, |l| {
        l.max_attribute_bytes
    });

    let dash = run.all(broadcast_dash::limits::Limits::for_profile);
    run.non_media("dash Limits::max_bytes", &dash, |l| l.xml.max_bytes);
    run.non_media("dash Limits::max_attribute_bytes", &dash, |l| {
        l.xml.max_attribute_bytes
    });

    let cpix = run.all(broadcast_cpix::Limits::for_profile);
    run.non_media("cpix Limits::max_bytes", &cpix, |l| l.xml.max_bytes);
    run.non_media("cpix Limits::max_attribute_bytes", &cpix, |l| {
        l.xml.max_attribute_bytes
    });
    let cap_fields: [(&str, CapField); 7] = [
        ("cpix Limits::max_keys", |l| l.max_keys),
        ("cpix Limits::max_drm_systems", |l| l.max_drm_systems),
        ("cpix Limits::max_rules", |l| l.max_rules),
        ("cpix Limits::max_periods", |l| l.max_periods),
        ("cpix Limits::max_recipients", |l| l.max_recipients),
        ("cpix Limits::max_signatures", |l| l.max_signatures),
        ("cpix Limits::max_update_history", |l| l.max_update_history),
    ];
    for (name, field) in cap_fields {
        run.non_decreasing(name, &cpix, field);
    }

    let hls = run.all(broadcast_hls::limits::Limits::for_profile);
    run.non_media("hls Limits::max_playlist_bytes", &hls, |l| {
        l.max_playlist_bytes
    });
    run.media("hls Limits::max_segment_bytes", &hls, |l| {
        l.max_segment_bytes
    });

    let smooth = run.all(broadcast_smooth::SmoothLimits::for_profile);
    run.non_media(
        "SmoothLimits::max_codec_private_data_hex_len",
        &smooth,
        |l| l.max_codec_private_data_hex_len,
    );

    run.all(broadcast_net::backoff::RetrySchedule::for_profile);
    run.all(broadcast_net::timeouts::Timeouts::for_profile);
    run.all(rist_runtime::tunnel::psk::PskLimits::for_profile);
    run.all(rist_runtime::tunnel::endpoint::TunnelTimings::for_profile);
    run.all(broadcast_net::backoff::ReconnectPolicy::for_profile);
    run.all(broadcast_net::driver::DriverConfig::for_profile);

    let carousel = run.all(dvb_si::carousel::ReassemblerLimits::for_profile);
    run.media("ReassemblerLimits::max_module_size", &carousel, |l| {
        l.max_module_size
    });
    run.all(dvb_si::collect::EitCollector::for_profile);
    run.all(dvb_si::collect::SectionSetCollector::for_profile);
    run.all(dvb_si::demux::SiDemuxConfig::for_profile);
    run.all(dvb_si::epg::EpgLimits::for_profile);
    run.all(dvb_si::epg::EpgStore::for_profile);
    run.all(dvb_si::mux::SiMuxLimits::for_profile);
    run.all(dvb_si::services::ServiceListLimits::for_profile);
    run.all(dvb_t2mi::pump::RawLimits::for_profile);
    run.all(dvb_conformance::Config::for_profile);
    run.all(dvb_conformance::ConformanceMonitor::for_profile);
    run.all(compliance_probe::PcrLimits::for_profile);
    run.all(scte35_splice::tracker::TrackerLimits::for_profile);
    run.all(caption_convert::TtmlLimits::for_profile);
    run.all(ttml_subtitle::flatten::FlattenLimits::for_profile);
    run.all(ts_remux::RemuxLimits::for_profile);

    let ps = run.all(mpeg_ps::PsLimits::for_profile);
    run.non_media("PsLimits::max_pes_bytes", &ps, |l| l.max_pes_bytes);

    let isobmff = run.all(isobmff::Limits::for_profile);
    run.media("isobmff Limits::max_moov_bytes", &isobmff, |l| {
        l.max_moov_bytes
    });
    run.media("isobmff Limits::max_sample_bytes", &isobmff, |l| {
        l.max_sample_bytes
    });
    run.media("isobmff Limits::max_fragment_bytes", &isobmff, |l| {
        l.max_fragment_bytes
    });
    run.non_media("isobmff Limits::max_metadata_item_bytes", &isobmff, |l| {
        l.max_metadata_item_bytes
    });
    run.all(isobmff::gpmf::GpmfLimits::for_profile);

    let matroska = run.all(broadcast_matroska::Limits::for_profile);
    run.media(
        "broadcast-matroska Limits::max_element_bytes",
        &matroska,
        |l| l.max_element_bytes(),
    );
    run.non_media(
        "broadcast-matroska Limits::max_master_bytes",
        &matroska,
        |l| l.max_master_bytes(),
    );

    // Recorded exception (#5047): DVB subtitle region buffers are a display
    // canvas bound, not a media unit cap: the spec's own figures are 80
    // kbytes for an Embedded legacy decoder that cannot handle a display
    // definition segment and 320 kbytes (one 720x576 8-bit frame) for a
    // decoder that handles one (EN 300 743 §5.2.1), and both are below the
    // 4K unit ceiling by design. The counts grow with the profile.
    let subtitle = run.all(dvb_subtitle::decoder::state::DecoderLimits::for_profile);
    run.non_decreasing(
        "dvb-subtitle DecoderLimits::max_region_bytes",
        &subtitle,
        |l| l.max_region_bytes,
    );
    run.non_decreasing("dvb-subtitle DecoderLimits::max_regions", &subtitle, |l| {
        l.max_regions
    });
    run.non_decreasing("dvb-subtitle DecoderLimits::max_cluts", &subtitle, |l| {
        l.max_cluts
    });

    // `SubtitleLimits` carries the same three DVB bounds (from
    // `DecoderLimits::for_profile`) plus the pending-event count, which grows
    // with the profile.
    let events = run.all(broadcast_subtitle::SubtitleLimits::for_profile);
    run.non_decreasing(
        "broadcast-subtitle SubtitleLimits::max_region_bytes",
        &events,
        |l| l.max_region_bytes,
    );
    run.non_decreasing(
        "broadcast-subtitle SubtitleLimits::max_regions",
        &events,
        |l| l.max_regions,
    );
    run.non_decreasing(
        "broadcast-subtitle SubtitleLimits::max_cluts",
        &events,
        |l| l.max_cluts,
    );
    run.non_decreasing(
        "broadcast-subtitle SubtitleLimits::max_pending_events",
        &events,
        |l| l.max_pending_events,
    );
}

fn check_transmux(run: &mut Run) {
    let mkv = run.all(transmux::matroska_demux::MatroskaDemuxConfig::for_profile);
    run.media("MatroskaDemuxConfig::max_held_bytes", &mkv, |l| {
        l.max_held_bytes()
    });
    run.media("MatroskaDemuxConfig::max_unspaced_hold_bytes", &mkv, |l| {
        l.max_unspaced_hold_bytes()
    });
    let ts = run.all(transmux::TsDemuxLimits::for_profile);
    run.media("TsDemuxLimits::max_pes_unit_bytes", &ts, |l| {
        l.max_pes_unit_bytes
    });
    run.media("TsDemuxLimits::max_probe_backlog_bytes", &ts, |l| {
        l.max_probe_backlog_bytes
    });
    run.media("TsDemuxLimits::max_probe_backlog_total_bytes", &ts, |l| {
        l.max_probe_backlog_total_bytes
    });
    run.media("TsDemuxLimits::max_unattributed_bytes", &ts, |l| {
        l.max_unattributed_bytes
    });
    run.at_least_a_unit("TsDemuxLimits::max_pes_total_bytes", &ts, |l| {
        l.max_pes_total_bytes
    });

    let ps = run.all(transmux::PsDemuxLimits::for_profile);
    run.media("PsDemuxLimits::max_unit_bytes", &ps, |l| l.max_unit_bytes);
    run.media("PsDemuxLimits::max_total_held_bytes", &ps, |l| {
        l.max_total_held_bytes
    });
    run.at_least_a_unit("PsDemuxLimits::max_held_bytes", &ps, |l| l.max_held_bytes);

    let rtp = run.all(transmux::RtpStreamLimits::for_profile);
    run.media("RtpStreamLimits::max_au_bytes", &rtp, |l| l.max_au_bytes);

    run.all(rtp_packet::SourceLimits::for_profile);
    let ingest = run.all(rtp_packet::ingest::IngestLimits::for_profile);
    run.non_decreasing("IngestLimits::reorder_packets", &ingest, |l| {
        l.reorder_packets as u64
    });
    run.non_decreasing("IngestLimits::reorder_bytes", &ingest, |l| {
        l.reorder_bytes as u64
    });
    let st2110 = run.all(rtp_packet::payload::st2110_20::DepacketiseLimits::for_profile);
    run.media("DepacketiseLimits::max_picture_octets", &st2110, |l| {
        l.max_picture_octets
    });

    let vp9 = run.all(broadcast_bitstream::vp9::Vp9Limits::for_profile);
    run.media("Vp9Limits::max_sample_bytes", &vp9, |limits| {
        limits.max_sample_bytes() as u64
    });
    let av1 = run.all(broadcast_bitstream::av1::Av1Limits::for_profile);
    run.media("Av1Limits::max_obu_bytes", &av1, |l| l.max_obu_bytes());

    let pending = run.all(transmux::segmenter::PendingLimits::for_profile);
    run.media("PendingLimits::max_bytes", &pending, |l| l.max_bytes);

    let interleave = run.all(transmux::mux_stage::InterleaveLimits::for_profile);
    run.media("InterleaveLimits::max_held_bytes", &interleave, |l| {
        l.max_held_bytes
    });

    run.all(transmux::FlvDemuxLimits::for_profile);
    run.all(transmux::TimelineJumpConfig::for_profile);
    run.all(transmux::TsHlsTimings::for_profile);
}

fn check_runtimes(run: &mut Run) {
    let smooth = run.all(smooth_runtime::SmoothTuning::for_profile);
    run.non_media("SmoothTuning::max_fragment_bytes", &smooth, |l| {
        l.max_fragment_bytes
    });
    run.all(dash_runtime::client::DashTimings::for_profile);
    let bounds = run.all(dash_runtime::client::DashBounds::for_profile);
    run.non_media("DashBounds::utc_max_body_bytes", &bounds, |l| {
        l.utc_max_body_bytes
    });
    let pull = run.all(dash_runtime::client::PullLimits::for_profile);
    run.media("PullLimits::max_segment_bytes", &pull, |l| {
        l.max_segment_bytes
    });
    run.non_media("PullLimits::limits.max_bytes", &pull, |l| {
        l.limits.xml.max_bytes
    });
    run.non_media("PullLimits::limits.max_attribute_bytes", &pull, |l| {
        l.limits.xml.max_attribute_bytes
    });
    let ingest = run.all(dash_runtime::ingest::DashifIngestLimits::for_profile);
    run.media("DashifIngestLimits::max_object_bytes", &ingest, |l| {
        l.max_object_bytes
    });
    run.non_media(
        "DashifIngestLimits::max_buffered_object_bytes",
        &ingest,
        |l| l.max_buffered_object_bytes,
    );
    run.all(dash_runtime::ingest::takeover::TakeoverTimings::for_profile);
    run.all(dash_runtime::limits::AddressBounds::for_profile);
    let receiver = run.all(dash_runtime::ingest::interface2::receiver::ReceiverLimits::for_profile);
    run.media("ReceiverLimits::max_object_bytes", &receiver, |l| {
        l.max_object_bytes
    });
    run.all(dash_runtime::ingest::interface2::sender::SenderLimits::for_profile);
    run.all(dash_runtime::ingest::interface2::sender::SenderTimings::for_profile);

    let cache = run.all(dvr_runtime::fs::CacheLimits::for_profile);
    run.non_media("CacheLimits::playlist.max_playlist_bytes", &cache, |l| {
        l.playlist.max_playlist_bytes
    });
    run.media("CacheLimits::playlist.max_segment_bytes", &cache, |l| {
        l.playlist.max_segment_bytes
    });
    run.all(dvr_runtime::RetentionLimits::for_profile);
    let archive = run.all(|p| {
        dvr_runtime::ArchiveConfig::for_profile(
            p,
            dvr_runtime::ArchiveContainer::Fmp4,
            std::time::Duration::from_secs(6),
        )
    });
    run.non_media("ArchiveConfig::max_playlist_bytes", &archive, |l| {
        l.max_playlist_bytes
    });

    let client = run.all(hls_runtime::client::ClientBounds::for_profile);
    run.media("ClientBounds::max_pending_keyed_bytes", &client, |l| {
        l.max_pending_keyed_bytes
    });
    run.media("ClientBounds::max_pending_demux_bytes", &client, |l| {
        l.max_pending_demux_bytes
    });
    run.non_media("ClientBounds::max_init_bytes", &client, |l| {
        l.max_init_bytes
    });
    let session = run.all(hls_runtime::client::SessionLimits::for_profile);
    run.non_media("SessionLimits::max_in_flight", &session, |l| {
        l.max_in_flight
    });
    run.non_decreasing("SessionLimits::max_failures", &session, |l| l.max_failures);
    run.all(|p| {
        hls_runtime::server::HlsOriginConfig::for_profile(
            p,
            trunk(p),
            Duration::from_secs(2),
            NonZeroUsize::MIN,
            0,
            isobmff::Limits::for_profile(p),
        )
    });

    let rtsp = run.all(rtsp_runtime::RtspLimits::for_profile);
    run.non_media("RtspLimits::max_head_bytes", &rtsp, |l| l.max_head_bytes);
    run.non_media("RtspLimits::max_message_bytes", &rtsp, |l| {
        l.max_message_bytes
    });
    run.non_media("RtspLimits::max_inbound_bytes", &rtsp, |l| {
        l.max_inbound_bytes
    });
    let rtsp2 = run.all(rtsp_runtime::v2::HeaderLimits::for_profile);
    run.non_media("v2::HeaderLimits::max_value_bytes", &rtsp2, |l| {
        l.max_value_bytes
    });
    let rtsp2_engine = run.all(rtsp_runtime::v2::Rtsp2Limits::for_profile);
    run.non_media("v2::Rtsp2Limits::transport", &rtsp2_engine, |l| {
        l.transport.max_inbound_bytes
    });
    let rtsp2_parameters = run.all(rtsp_runtime::v2::ParameterLimits::for_profile);
    run.non_media("v2::ParameterLimits::max_bytes", &rtsp2_parameters, |l| {
        l.max_bytes
    });
    run.non_decreasing(
        "v2::ParameterLimits::max_parameters",
        &rtsp2_parameters,
        |l| l.max_parameters,
    );
    let rtsp2_server = run.all(rtsp_runtime::v2::Rtsp2ServerLimits::for_profile);
    run.non_decreasing("v2::Rtsp2ServerLimits::engine", &rtsp2_server, |l| {
        l.engine.transport.max_message_bytes
    });
    run.non_decreasing("v2::Rtsp2ServerLimits head", &rtsp2_server, |l| {
        l.engine.transport.max_head_bytes
    });
    run.non_decreasing("v2::Rtsp2ServerLimits inbound", &rtsp2_server, |l| {
        l.engine.transport.max_inbound_bytes
    });

    let ssai = run.all(ssai_runtime::SessionLimits::for_profile);
    run.non_media("ssai SessionLimits::max_decision_text_bytes", &ssai, |l| {
        l.max_decision_text_bytes
    });

    run.all(buffering_runtime::config::JitterConfig::for_profile);
    run.all(buffering_runtime::config::PolicyConfig::for_profile);
    run.all(buffering_runtime::config::ControllerConfig::for_profile);
    run.all(buffering_runtime::pacer::PacerConfig::for_profile);
    run.all(buffering_runtime::pacer::PacerConfig::for_rtp_profile);
    run.all(buffering_runtime::pacer::RtpSpreadConfig::for_profile);
    run.all(media_doctor::metrics_server::MetricsServerConfig::for_profile);
    run.all(media_doctor::WatchLimits::for_profile);
    run.all(media_doctor::HlsReloadLimits::for_profile);
    run.all(multimux::config::SignallingLimits::for_profile);
    run.all(webrtc_runtime::AuthBounds::for_profile);
    let epoch = std::time::Instant::now();
    run.all(|p| webrtc_runtime::media::MediaTransportBounds::for_profile(p, epoch));
}

fn check_media_plane(run: &mut Run) {
    let file = run.all(media_plane::file_stream::FileStreamLimits::for_profile);
    run.media("FileStreamLimits::start_window_bytes", &file, |l| {
        l.start_window_bytes
    });
    let handshake =
        media_plane::HandshakePolicy::establish_by(broadcast_core::stage::Instant::from_millis(0));
    run.all(|p| media_plane::IngestConfig::for_profile(p, handshake));
    run.all(media_plane::publish_queue::PublishQueueLimits::for_profile);
    run.all(media_plane::segmenter::audio::AudioFollowerLimits::for_profile);
    let segmenter = run.all(media_plane::segmenter::program::SegmenterLimits::for_profile);
    run.media("SegmenterLimits::idr_hold_max_bytes", &segmenter, |l| {
        l.idr_hold_max_bytes
    });
    run.all(media_plane::trunk::TrunkLimits::for_profile);
    let held = run.all(media_plane::ts_session::HeldLimits::for_profile);
    run.media("HeldLimits::bytes", &held, |l| l.bytes);
    let session = run.all(media_plane::ts_session::TsSessionLimits::for_profile);
    run.media("TsSessionLimits::held.bytes", &session, |l| l.held.bytes);
    run.all(|p| {
        st2022::seamless::MergeBounds::for_profile(
            p,
            st2022::seamless::ReceiverClass::A,
            st2022::seamless::StreamClass::Hbr,
        )
    });
}

fn check_protocol_runtimes(run: &mut Run) {
    run.all(rtmp_runtime::chunk::ChunkLimits::for_profile);
    run.all(rtmp_runtime::amf0::Amf0Limits::for_profile);
    run.all(rtmp_runtime::client::ClientLimits::for_profile);
    run.all(rtmp_runtime::server::ServerLimits::for_profile);
    run.all(rtmp_runtime::server::RtmpServerConfig::for_profile);
    run.all(rtmp_runtime::client::RtmpClientConfig::for_profile);
    run.all(rtmp_runtime::engine::Bounds::for_profile);
    run.all(rtmp_runtime::engine::Timings::for_profile);
    run.all(rtsp_runtime::v1::Bounds::for_profile);
    run.all(rtsp_runtime::v1::Timings::for_profile);
    run.all(srt_runtime::arq::ReceiverBounds::for_profile);
    run.all(srt_runtime::arq::SenderBounds::for_profile);
    run.all(srt_runtime::arq::ArqBounds::for_profile);
    run.all(srt_runtime::io::ListenerLimits::for_profile);
    run.all(srt_runtime::handshake_sm::HandshakeConfig::for_profile);
    run.all(srt_runtime::link::LinkCadence::for_profile);
    run.all(srt_runtime::io::ChannelCapacities::for_profile);
    run.all(srt_runtime::io::IoConfig::for_profile);
    run.all(srt_runtime::io::CloseTimings::for_profile);
}

fn check_client(run: &mut Run) {
    let session = run.all(broadcast_client::bounds::SessionLimits::for_profile);
    run.non_media("client SessionLimits::max_manifest_bytes", &session, |l| {
        l.max_manifest_bytes
    });
    run.media("client SessionLimits::max_segment_bytes", &session, |l| {
        l.max_segment_bytes
    });
    run.all(broadcast_client::bounds::SessionTimings::for_profile);
    run.all(broadcast_client::bounds::RetryBounds::for_profile);
    run.all(broadcast_client::bounds::TsHttpTimings::for_profile);
    run.all(broadcast_client::bounds::TsHttpBounds::for_profile);
    run.all(broadcast_client::bounds::UdpReorderLimits::for_profile);
    run.all(broadcast_client::bounds::SrtTimings::for_profile);
    run.all(broadcast_client::bounds::RtmpPlayBounds::for_profile);
    run.all(broadcast_client::bounds::PlayoutLeads::for_profile);

    let engine = run.all(broadcast_client::bounds::EngineBounds::for_profile);
    run.non_media("EngineBounds::auth_limits.max_cookie_bytes", &engine, |l| {
        l.auth_limits.max_cookie_bytes
    });
    run.non_media("EngineBounds::auth_limits.max_path_bytes", &engine, |l| {
        l.auth_limits.max_path_bytes
    });
    run.non_media("EngineBounds::auth_limits.max_header_bytes", &engine, |l| {
        l.auth_limits.max_header_bytes
    });
    run.non_media("EngineBounds::hls_bounds.max_init_bytes", &engine, |l| {
        l.hls_bounds.max_init_bytes
    });
    run.at_least_a_unit(
        "EngineBounds::hls_bounds.max_pending_keyed_bytes",
        &engine,
        |l| l.hls_bounds.max_pending_keyed_bytes,
    );
    run.at_least_a_unit(
        "EngineBounds::hls_bounds.max_pending_demux_bytes",
        &engine,
        |l| l.hls_bounds.max_pending_demux_bytes,
    );

    let tuning = run.all(broadcast_client::bounds::SourceTuning::for_profile);
    run.non_media(
        "SourceTuning::smooth.manifest.xml.max_bytes",
        &tuning,
        |l| l.smooth.manifest.xml.max_bytes,
    );
    run.media("SourceTuning::smooth.max_fragment_bytes", &tuning, |l| {
        l.smooth.max_fragment_bytes
    });
    run.at_least_a_unit("SourceTuning::smooth.max_held_bytes", &tuning, |l| {
        l.smooth.max_held_bytes
    });
    run.all(|p| broadcast_client::Config::for_profile(p, broadcast_client::SourceKind::Auto));
}

fn check_every_preset(run: &mut Run) {
    check_wire_and_manifest_crates(run);
    check_transmux(run);
    check_runtimes(run);
    check_media_plane(run);
    check_protocol_runtimes(run);
    check_client(run);
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

fn module_path(crate_dir: &str, file: &str) -> String {
    let inner = file
        .strip_prefix(&format!("{crate_dir}/src/"))
        .and_then(|rest| rest.strip_suffix(".rs"))
        .expect("a src file");
    let mut parts: Vec<&str> = inner.split('/').collect();
    if matches!(parts.last(), Some(&"lib" | &"mod")) {
        parts.pop();
    }
    let mut path = vec![crate_dir.replace('-', "_")];
    path.extend(parts.into_iter().map(str::to_string));
    path.join("::")
}

fn git_grep(root: &Path, pattern: &str, paths: &[&str]) -> Vec<(String, usize)> {
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["grep", "-n", "-E", pattern, "--"])
        .args(paths)
        .output()
        .expect("git grep");
    String::from_utf8(out.stdout)
        .expect("git grep text")
        .lines()
        .filter_map(|line| {
            let mut fields = line.splitn(3, ':');
            let file = fields.next()?.to_string();
            let number = fields.next()?.parse().ok()?;
            Some((file, number))
        })
        .collect()
}

fn impl_type(source: &str, line: usize) -> String {
    let lines: Vec<&str> = source.lines().take(line).collect();
    let header = lines
        .iter()
        .rev()
        .find(|text| text.starts_with("impl"))
        .expect("for_profile sits in an impl block");
    let after = header
        .strip_prefix("impl")
        .expect("impl header")
        .trim_start_matches(|ch: char| ch != ' ')
        .trim_start();
    after
        .chars()
        .take_while(|ch| ch.is_ascii_alphanumeric() || *ch == '_')
        .collect()
}

fn use_statements(source: &str, head: &str) -> Vec<String> {
    let mut statements = Vec::new();
    let mut rest = source;
    while let Some(at) = rest.find(head) {
        let tail = &rest[at + head.len()..];
        let end = tail.find(';').expect("use statement ends");
        statements.push(tail[..end].split_whitespace().collect());
        rest = &tail[end..];
    }
    statements
}

fn names(statement: &str, name: &str) -> bool {
    statement
        .split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_'))
        .any(|word| word == name)
}

fn module_prefix(statement: &str, name: &str) -> String {
    let cut = statement.find('{').unwrap_or_else(|| {
        statement
            .rfind(&format!("::{name}"))
            .map_or(0, |at| at + "::".len())
    });
    statement[..cut].trim_end_matches("::").to_string()
}

/// The module of `name` as the impl file imports it, following a crate-root
/// `pub use` when the import names the root.
fn imported_module(root: &Path, crate_dir: &str, source: &str, name: &str) -> String {
    let statement = use_statements(source, "use crate::")
        .into_iter()
        .find(|statement| names(statement, name))
        .unwrap_or_else(|| panic!("{crate_dir}: no `use crate::` names {name}"));
    let mut prefix = module_prefix(&statement, name);
    if prefix.is_empty() || prefix == name {
        let lib = std::fs::read_to_string(root.join(crate_dir).join("src/lib.rs")).expect("lib.rs");
        let export = use_statements(&lib, "pub use ")
            .into_iter()
            .find(|statement| names(statement, name))
            .unwrap_or_else(|| panic!("{crate_dir}: lib.rs does not export {name}"));
        prefix = module_prefix(&export, name);
    }
    format!("{}::{prefix}", crate_dir.replace('-', "_"))
}

/// The defining path of every type with a `for_profile` constructor: the
/// module of its `struct`/`enum` in the same crate.
fn every_preset_type() -> BTreeSet<String> {
    let root = workspace_root();
    let mut types = BTreeSet::new();
    for (file, line) in git_grep(&root, r"fn for_profile\(", &["*/src/*.rs"]) {
        let crate_dir = file.split('/').next().expect("crate dir").to_string();
        if crate_dir == "workspace-guards" {
            continue;
        }
        let source = std::fs::read_to_string(root.join(&file)).expect("source");
        let name = impl_type(&source, line);
        let definitions = git_grep(
            &root,
            &format!(r"^[[:space:]]*pub(\([a-z]+\))? (struct|enum) {name}([^[:alnum:]_]|$)"),
            &[&format!("{crate_dir}/src")],
        );
        let homes: Vec<String> = definitions
            .iter()
            .map(|(defined, _)| module_path(&crate_dir, defined))
            .collect();
        let home = match homes.as_slice() {
            [only] => only.clone(),
            many => {
                let wanted = if many.contains(&module_path(&crate_dir, &file)) {
                    module_path(&crate_dir, &file)
                } else {
                    imported_module(&root, &crate_dir, &source, &name)
                };
                many.iter()
                    .find(|home| **home == wanted)
                    .unwrap_or_else(|| panic!("{crate_dir}: {name} not resolved among {many:?}"))
                    .clone()
            }
        };
        types.insert(format!("{home}::{name}"));
    }
    types
}

#[test]
fn every_for_profile_constructor_is_called() {
    let found = every_preset_type();
    assert!(
        found.len() > 80,
        "git grep found only {} presets",
        found.len()
    );
    let mut run = Run::default();
    check_every_preset(&mut run);
    let uncalled: Vec<_> = found.difference(&run.called).collect();
    assert!(
        uncalled.is_empty(),
        "for_profile constructors not called: {uncalled:?}"
    );
    let unknown: Vec<_> = run.called.difference(&found).collect();
    assert!(
        unknown.is_empty(),
        "called types with no for_profile found: {unknown:?}"
    );
}

#[test]
fn media_and_non_media_caps_follow_the_rule() {
    let mut run = Run::default();
    check_every_preset(&mut run);
    assert!(run.faults.is_empty(), "{:#?}", run.faults);
}

#[test]
fn a_planted_per_profile_difference_is_caught() {
    let mut presets = Profile::ALL.map(isobmff::Limits::for_profile);
    presets[2] = presets[2].with_max_sample_bytes(presets[2].max_sample_bytes * 2);
    let mut faults = Vec::new();
    media(&mut faults, "planted sample", &presets, |l| {
        l.max_sample_bytes
    });
    assert_eq!(faults.len(), 1, "{faults:?}");

    let mut presets = Profile::ALL.map(rtsp_runtime::RtspLimits::for_profile);
    presets[0] = presets[0].with_max_head_bytes(presets[0].max_head_bytes / 2);
    let mut faults = Vec::new();
    non_media(&mut faults, "planted head", &presets, |l| l.max_head_bytes);
    assert_eq!(faults.len(), 1, "{faults:?}");
}

#[test]
fn a_planted_unit_below_the_4k_ceiling_is_caught() {
    let presets = Profile::ALL
        .map(|p| transmux::RtpStreamLimits::for_profile(p).with_max_au_bytes(UNIT_BYTES_4K / 2));
    let mut faults = Vec::new();
    media(&mut faults, "planted access unit", &presets, |l| {
        l.max_au_bytes
    });
    assert_eq!(faults.len(), 1, "{faults:?}");
}
