#[cfg(all(feature = "whip", feature = "whep", test))]
#[path = "seam_tests/accept_lifecycle.rs"]
#[doc = "Test-only module."]
pub mod accept_lifecycle;
#[cfg(all(feature = "whip", test))]
#[path = "seam_tests/ingest_drive_golden.rs"]
#[doc = "Test-only module."]
pub mod ingest_drive_golden;
#[cfg(all(feature = "whip", feature = "whep", test))]
#[path = "seam_tests/limit_budgets.rs"]
#[doc = "Test-only module."]
pub mod limit_budgets;
#[cfg(all(feature = "whip", feature = "whep", test))]
#[path = "seam_tests/rtmp_read_failure.rs"]
#[doc = "Test-only module."]
pub mod rtmp_read_failure;
#[path = "seam_tests/sdp_session.rs"]
#[cfg(test)]
#[doc = "Test-only module."]
pub mod sdp_session;
#[cfg(all(feature = "whep", test))]
#[path = "seam_tests/spawn_ownership.rs"]
#[doc = "Test-only module."]
pub mod spawn_ownership;
#[cfg(test)]
#[path = "seam_tests/srt_url_golden.rs"]
#[doc = "Test-only module."]
pub mod srt_url_golden;
#[cfg(test)]
#[path = "seam_tests/url_builders.rs"]
#[doc = "Test-only module."]
pub mod url_builders;
#[cfg(all(feature = "whep", test))]
#[path = "seam_tests/whep_http.rs"]
#[doc = "Test-only module."]
pub mod whep_http;
#[cfg(all(feature = "whep", test))]
#[path = "seam_tests/whep_sdp_golden.rs"]
#[doc = "Test-only module."]
pub mod whep_sdp_golden;
#[cfg(all(feature = "whep", test))]
#[path = "seam_tests/whep_session_resource.rs"]
#[doc = "Test-only module."]
pub mod whep_session_resource;
#[cfg(all(feature = "whip", test))]
#[path = "seam_tests/whip_http.rs"]
#[doc = "Test-only module."]
pub mod whip_http;
#[cfg(all(feature = "whip", test))]
#[path = "seam_tests/whip_session_resource.rs"]
#[doc = "Test-only module."]
pub mod whip_session_resource;
#[cfg(all(feature = "whip", test))]
#[path = "seam_tests/whip_whep_sdp.rs"]
#[doc = "Test-only module."]
pub mod whip_whep_sdp;
#[path = "seam_tests/whip_whep_sdp_documents.rs"]
#[cfg(all(feature = "whip", feature = "whep", test))]
#[doc = "Test-only module."]
pub mod whip_whep_sdp_documents;
#[cfg(all(feature = "whip", test))]
#[path = "seam_tests/whip_whep_timers.rs"]
#[doc = "Test-only module."]
pub mod whip_whep_timers;

#[doc = "Test-only module."]
pub mod time_codec;

#[doc = "Test-only module."]
pub mod admin_api;

#[doc = "Test-only module."]
pub mod catchup_e2e;

#[doc = "Test-only module."]
pub mod cold_playlist_hold;

#[doc = "Test-only module."]
pub mod damage_policy;

#[doc = "Test-only module."]
pub mod dash_pull_route;

#[doc = "Test-only module."]
pub mod dashif_ingest_e2e;

#[doc = "Test-only module."]
pub mod dispatch_ingest;

#[doc = "Test-only module."]
pub mod file_route;

#[doc = "Test-only module."]
pub mod hls_pull_live;

#[doc = "Test-only module."]
pub mod http2_h2c;

#[doc = "Test-only module."]
pub mod origin_pdt;

#[doc = "Test-only module."]
pub mod push_serve;

#[doc = "Test-only module."]
pub mod rtp_ffmpeg_route;

#[doc = "Test-only module."]
pub mod server_timeouts;

#[doc = "Test-only module."]
pub mod smooth_oracle;

#[cfg(all(feature = "whep", test))]
#[doc = "Test-only module."]
pub mod soak_whep_peers;

#[doc = "Test-only module."]
pub mod srt_ingest_route;

#[doc = "Test-only module."]
pub mod ts_hls_idr_fallback;

#[doc = "Test-only module."]
pub mod ts_hls_idr;

#[doc = "Test-only module."]
pub mod ts_hls_oracle;

#[doc = "Test-only module."]
pub mod whep_mediamtx;

#[doc = "Test-only module."]
pub mod whip_ffmpeg;

#[doc = "Test-only module."]
#[doc = "Test-only item."]
pub mod whep_egress;

#[doc = "Test-only module."]
#[doc = "Test-only item."]
pub mod whip_ingest;

#[doc = "Test-only module."]
#[doc = "Test-only item."]
pub mod mp4_file_memory;

#[cfg(all(feature = "whip", feature = "whep", test))]
#[doc = "Test-only module."]
pub mod webrtc_client_mediamtx;

#[doc = "Test-only module."]
pub mod ingest_pes_ceiling;

#[doc = "Test-only module."]
pub mod push_negotiate;

#[doc = "Test-only module."]
pub mod push_rtsp_wire;
