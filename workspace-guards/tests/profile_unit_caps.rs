//! Preset unit caps are ceilings, not per-profile allocations (#4809).
//!
//! Every profile, `Embedded` included, accepts real 4K media: a per-unit byte
//! cap has one value across all four profiles and reaches the shared 4K floor.

use broadcast_core::Profile;

fn assert_4k_unit(name: &str, values: [usize; 4]) {
    let floor = broadcast_common::unit_caps::UNIT_BYTES_4K;
    assert!(
        values.iter().all(|value| *value == values[0]),
        "{name} differs by profile: {values:?}"
    );
    assert!(
        values.iter().all(|value| *value >= floor),
        "{name} below the 4K floor {floor}: {values:?}"
    );
}

fn caps(name: &str, value: impl Fn(Profile) -> usize) {
    assert_4k_unit(name, Profile::ALL.map(value));
}

#[test]
fn document_and_media_unit_caps_are_equal_and_4k_safe() {
    caps("xml document", |p| {
        broadcast_common::xml_chars::XmlLimits::for_profile(p).max_bytes
    });
    caps("xml attribute", |p| {
        broadcast_common::xml_chars::XmlLimits::for_profile(p).max_attribute_bytes
    });
    caps("dash document", |p| {
        broadcast_dash::limits::Limits::for_profile(p).max_bytes
    });
    caps("dash attribute", |p| {
        broadcast_dash::limits::Limits::for_profile(p).max_attribute_bytes
    });
    caps("hls playlist", |p| {
        broadcast_hls::limits::Limits::for_profile(p).max_playlist_bytes
    });
    caps("hls segment", |p| {
        broadcast_hls::limits::Limits::for_profile(p).max_segment_bytes
    });
    caps("auth cookie", |p| {
        broadcast_auth::AuthLimits::for_profile(p).max_cookie_bytes
    });
    caps("auth path", |p| {
        broadcast_auth::AuthLimits::for_profile(p).max_path_bytes
    });
    caps("auth header", |p| {
        broadcast_auth::AuthLimits::for_profile(p).max_header_bytes
    });
    caps("rtsp head", |p| {
        rtsp_runtime::limits::RtspLimits::for_profile(p).max_head_bytes
    });
    caps("rtsp message", |p| {
        rtsp_runtime::limits::RtspLimits::for_profile(p).max_message_bytes
    });
    caps("rtsp inbound", |p| {
        rtsp_runtime::limits::RtspLimits::for_profile(p).max_inbound_bytes
    });
    caps("archive playlist", |p| {
        dvr_runtime::fs::CacheLimits::for_profile(p)
            .playlist
            .max_playlist_bytes
    });
    caps("file start window", |p| {
        media_plane::file_stream::FileStreamLimits::for_profile(
            p,
            transmux::matroska_demux::MatroskaDemuxConfig::new(
                test_harness::collect::matroska_limits(),
                0,
                0,
            ),
        )
        .start_window_bytes
    });
    caps("idr hold", |p| {
        media_plane::segmenter::program::SegmenterLimits::for_profile(p).idr_hold_max_bytes
    });
    caps("moov", |p| {
        isobmff::Limits::for_profile(p).max_moov_bytes as usize
    });
    caps("sample", |p| {
        isobmff::Limits::for_profile(p).max_sample_bytes as usize
    });
    caps("fragment", |p| {
        isobmff::Limits::for_profile(p).max_fragment_bytes as usize
    });
    caps("metadata item", |p| {
        isobmff::Limits::for_profile(p).max_metadata_item_bytes as usize
    });
    caps("carried box", |p| {
        isobmff::Limits::for_profile(p).max_carried_box_bytes as usize
    });
    caps("ts pes unit", |p| {
        transmux::TsDemuxLimits::for_profile(p)
            .max_pes_unit_bytes
            .get()
    });
    caps("ts unattributed", |p| {
        transmux::TsDemuxLimits::for_profile(p).max_unattributed_bytes
    });
    caps("ps unit", |p| {
        transmux::PsDemuxLimits::for_profile(p).max_unit_bytes
    });
    caps("rtp access unit", |p| {
        transmux::RtpStreamLimits::for_profile(p).max_au_bytes
    });
    caps("ssai decision", |p| {
        ssai_runtime::SessionLimits::for_profile(p).max_decision_text_bytes
    });
    caps("client manifest", |p| {
        broadcast_client::bounds::SessionLimits::for_profile(p).max_manifest_bytes
    });
    caps("smooth codec data", |p| {
        broadcast_smooth::SmoothLimits::for_profile(p).max_codec_private_data_hex_len
    });
    caps("dash utc body", |p| {
        dash_runtime::client::DashBounds::for_profile(p).utc_max_body_bytes
    });
    caps("carousel module", |p| {
        dvb_si::carousel::ReassemblerLimits::for_profile(p).max_module_size as usize
    });
    assert_eq!(
        isobmff::Limits::for_profile(Profile::Embedded).max_moov_bytes,
        256 * broadcast_core::units::MIB
    );
    assert_eq!(
        broadcast_common::xml_chars::XmlLimits::for_profile(Profile::Embedded).max_bytes,
        128 << 20
    );
}
