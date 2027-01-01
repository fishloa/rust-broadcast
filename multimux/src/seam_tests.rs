#[path = "seam_tests/accept_lifecycle.rs"]
#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod accept_lifecycle;
#[path = "seam_tests/ingest_drive_golden.rs"]
#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod ingest_drive_golden;
#[path = "seam_tests/limit_budgets.rs"]
#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod limit_budgets;
#[path = "seam_tests/rtmp_read_failure.rs"]
#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod rtmp_read_failure;
#[path = "seam_tests/rtsps_private_ca.rs"]
#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep", feature = "tls"))]
pub mod rtsps_private_ca;
#[path = "seam_tests/sdp_session.rs"]
#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod sdp_session;
#[path = "seam_tests/spawn_ownership.rs"]
#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod spawn_ownership;
#[path = "seam_tests/srt_encryption.rs"]
#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod srt_encryption;
#[path = "seam_tests/srt_url_golden.rs"]
#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod srt_url_golden;
#[path = "seam_tests/url_builders.rs"]
#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod url_builders;
#[path = "seam_tests/whep_http.rs"]
#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod whep_http;
#[path = "seam_tests/whep_port_in_use.rs"]
#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod whep_port_in_use;
#[path = "seam_tests/whep_sdp_golden.rs"]
#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod whep_sdp_golden;
#[path = "seam_tests/whep_session_resource.rs"]
#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod whep_session_resource;
#[path = "seam_tests/whip_http.rs"]
#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod whip_http;
#[path = "seam_tests/whip_keyframe_request.rs"]
#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod whip_keyframe_request;
#[path = "seam_tests/whip_rtcp_fb.rs"]
#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod whip_rtcp_fb;
#[path = "seam_tests/whip_session_resource.rs"]
#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod whip_session_resource;
#[path = "seam_tests/whip_whep_sdp.rs"]
#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod whip_whep_sdp;
#[path = "seam_tests/whip_whep_sdp_documents.rs"]
#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod whip_whep_sdp_documents;
#[path = "seam_tests/whip_whep_timers.rs"]
#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod whip_whep_timers;

#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod time_codec;

#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod admin_api;

#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod catchup_e2e;

#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod dash_tracks;

#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod dash_model;

#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod dash_av_dashjs;

#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod dash_av_emsg;

#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod damaged_archive_start;

#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod cold_playlist_hold;

#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod cold_mpd_hold;

#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod damage_policy;

#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod dash_pull_route;

#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod dashif_ingest_e2e;

#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod dashif_restart_e2e;

#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod dashif_interface2_e2e;

#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod dashif_cmaf_push_e2e;

#[doc = "Test-only module."]
#[cfg(test)]
pub mod push_after_refusal;

#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod dispatch_ingest;

#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod file_route;

#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod hls_pull_live;

#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod http2_h2c;

#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod origin_pdt;

#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod push_serve;

#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod rtp_ffmpeg_route;

#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod server_timeouts;

#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod smooth_oracle;

#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod soak_whep_peers;

#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod srt_ingest_route;

#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod ts_hls_idr_fallback;

#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod ts_hls_idr;

#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod ts_hls_oracle;

#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod whep_mediamtx;

#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod whip_ffmpeg;

#[doc = "Test-only module."]
#[doc = "Test-only item."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod whep_egress;

#[doc = "Test-only module."]
#[doc = "Test-only item."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod whep_browser_flood;

#[doc = "Test-only module."]
#[doc = "Test-only item."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod whip_ingest;

#[doc = "Test-only module."]
#[doc = "Test-only item."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod mp4_file_memory;

#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod webrtc_client_mediamtx;

#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod ingest_pes_ceiling;

#[doc = "Test-only module."]
#[cfg(test)]
pub mod push_negotiate;

#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod push_rtmp_close;

#[doc = "Test-only module."]
#[cfg(test)]
pub mod push_rtmp_reads;

#[doc = "Test-only module."]
#[cfg(test)]
pub mod push_rtmp_throughput;

#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod push_rtsp_wire;

#[doc = "Test-only module."]
#[cfg(all(test, feature = "tls", feature = "whip", feature = "whep"))]
pub mod push_rtmps;

#[doc = "Test-only module."]
#[cfg(all(test, feature = "tls", feature = "whip", feature = "whep"))]
pub mod push_rtsps;
#[path = "seam_tests/support.rs"]
#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod support;

#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod push_udp_cancel;

#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod push_flush_pacing;

#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod push_udp_write;

#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod webrtc_hostile_peers;

#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod write_stall;

#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod push_stalled_peer;

#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod memory_long_run;

#[path = "seam_tests/push_sender_sessions.rs"]
#[doc = "Test-only module."]
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod push_sender_sessions;
