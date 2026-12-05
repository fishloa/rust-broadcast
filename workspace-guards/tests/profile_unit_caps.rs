//! Preset unit caps are ceilings, not per-profile allocations (#4809).
//!
//! Every profile, `Embedded` included, accepts real 4K media: a per-unit byte
//! cap has one value across all four profiles and reaches the shared 4K floor.

use broadcast_core::Profile;

fn assert_equal(name: &str, values: [usize; 4]) {
    assert!(
        values.iter().all(|value| *value == values[0]),
        "{name} differs by profile: {values:?}"
    );
}

fn equal_caps(name: &str, value: impl Fn(Profile) -> usize) {
    assert_equal(name, Profile::ALL.map(value));
}

fn caps(name: &str, value: impl Fn(Profile) -> usize) {
    let values = Profile::ALL.map(value);
    assert_equal(name, values);
    let floor = broadcast_core::units::MIB as usize * 64;
    assert!(
        values.iter().all(|value| *value >= floor),
        "{name} below the 4K floor {floor}: {values:?}"
    );
}

#[test]
fn document_and_media_unit_caps_are_equal_and_4k_safe() {
    assert_eq!(broadcast_core::units::UNIT_BYTES_4K, 64 << 20);
    equal_caps("xml document", |p| {
        broadcast_common::xml_chars::XmlLimits::for_profile(p).max_bytes
    });
    equal_caps("xml attribute", |p| {
        broadcast_common::xml_chars::XmlLimits::for_profile(p).max_attribute_bytes
    });
    equal_caps("dash document", |p| {
        broadcast_dash::limits::Limits::for_profile(p).max_bytes
    });
    equal_caps("dash attribute", |p| {
        broadcast_dash::limits::Limits::for_profile(p).max_attribute_bytes
    });
    equal_caps("hls playlist", |p| {
        broadcast_hls::limits::Limits::for_profile(p).max_playlist_bytes
    });
    caps("hls segment", |p| {
        broadcast_hls::limits::Limits::for_profile(p).max_segment_bytes
    });
    equal_caps("auth cookie", |p| {
        broadcast_auth::AuthLimits::for_profile(p).max_cookie_bytes
    });
    equal_caps("auth path", |p| {
        broadcast_auth::AuthLimits::for_profile(p).max_path_bytes
    });
    equal_caps("auth header", |p| {
        broadcast_auth::AuthLimits::for_profile(p).max_header_bytes
    });
    equal_caps("rtsp head", |p| {
        rtsp_runtime::limits::RtspLimits::for_profile(p).max_head_bytes
    });
    equal_caps("rtsp message", |p| {
        rtsp_runtime::limits::RtspLimits::for_profile(p).max_message_bytes
    });
    equal_caps("rtsp inbound", |p| {
        rtsp_runtime::limits::RtspLimits::for_profile(p).max_inbound_bytes
    });
    equal_caps("archive playlist", |p| {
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
    equal_caps("ssai decision", |p| {
        ssai_runtime::SessionLimits::for_profile(p).max_decision_text_bytes
    });
    equal_caps("client manifest", |p| {
        broadcast_client::bounds::SessionLimits::for_profile(p).max_manifest_bytes
    });
    equal_caps("smooth codec data", |p| {
        broadcast_smooth::SmoothLimits::for_profile(p).max_codec_private_data_hex_len
    });
    equal_caps("dash utc body", |p| {
        dash_runtime::client::DashBounds::for_profile(p).utc_max_body_bytes
    });
    caps("dash ingest object", |p| {
        dash_runtime::ingest::DashifIngestLimits::for_profile(p).max_buffered_object_bytes
    });
    caps("pending un-cut segment", |p| {
        transmux::segmenter::PendingLimits::for_profile(p).max_bytes.get()
    });
    caps("interleave held media", |p| {
        transmux::mux_stage::InterleaveLimits::for_profile(p).max_held_bytes.get()
    });
    assert!(
        transmux::PsDemuxLimits::for_profile(Profile::Embedded).max_held_bytes
            >= broadcast_core::units::MIB as usize * 64
    );
    assert!(
        media_plane::ts_session::HeldLimits::for_profile(Profile::Embedded).bytes
            >= broadcast_core::units::MIB as usize * 64
    );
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
    assert_eq!(
        isobmff::Limits::for_profile(Profile::Embedded).max_carried_box_bytes,
        0
    );
}
