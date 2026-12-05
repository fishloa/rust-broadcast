mod admin_api;
mod audio_renditions;
mod blocking_reload_deadline;
mod catchup_e2e;
mod client_host_concurrent;
mod closed_captions;
mod cold_playlist_hold;
mod damage_policy;
mod dash_pull_route;
mod dash_sliding_window;
mod dashif_ingest_bounds;
mod dashif_ingest_e2e;
#[cfg(feature = "test-seams")]
mod dispatch_ingest;
mod dovi_route;
mod emsg_mp4box;
#[cfg(all(feature = "whip", feature = "whep", feature = "test-hooks"))]
mod error_variants;
mod example_configs;
mod file_reader;
mod file_route;
mod glass_to_glass;
mod harness_guard;
mod hdr10_route;
mod hdr10plus_route;
mod heaac_override;
mod hls_pull_auth_session;
mod hls_pull_keys;
mod hls_pull_live;
mod http2_h2c;
mod http_limits_from_config;
#[cfg(all(feature = "whip", feature = "test-hooks"))]
mod ingest_pes_ceiling;
#[cfg(all(feature = "whip", feature = "whep", feature = "test-hooks"))]
mod limit_values;
mod live_timeline_break;
mod master_503;
mod master_without_captions;
mod no_handroll_guard;
mod no_slot_park;
mod origin_content_type;
mod origin_gzip;
mod origin_hls_skip;
mod origin_iframe;
mod origin_llhls;
mod origin_pdt;
mod public_surface;
mod push_drive;
mod push_log_redaction;
mod push_negotiate;
mod push_rtmp;
mod push_rtmp_bounds;
mod push_rtsp;
mod push_rtsp_bounds;
#[cfg(feature = "test-hooks")]
mod push_rtsp_wire;
mod push_serve;
mod push_ts_stream;
mod push_wire_goldens;
mod reconnect_in_progress;
mod reconnect_policy;
#[cfg(all(feature = "whip", feature = "whep", feature = "test-hooks"))]
#[cfg(feature = "test-seams")]
mod rtp_ffmpeg_route;
mod rtsp_ingest;
mod rtsp_pull_golden;
mod rtsp_server_ffmpeg;
mod secret_hygiene;
mod send_sync;
mod server_timeouts;
mod shutdown_cancel;
#[cfg(feature = "test-seams")]
mod smooth_oracle;
mod smooth_output;
mod soak_load;
#[cfg(all(feature = "whep", feature = "test-hooks"))]
mod soak_whep_peers;
mod source_debug;
mod spawn_disposition;
mod split_audio;
mod srt_ingest_route;
#[cfg(feature = "test-seams")]
mod subtitle_webvtt;
#[path = "../support/mod.rs"]
mod support;
mod ts_hls_gap_oracle;
mod ts_hls_idr;
mod ts_hls_idr_fallback;
#[cfg(feature = "test-seams")]
mod ts_hls_oracle;
mod ts_http_policy;
mod ts_silent_pid;
mod udp_bind;
#[cfg(all(feature = "whip", feature = "test-hooks"))]
mod webrtc_client_mediamtx;
#[cfg(all(feature = "whep", feature = "test-hooks"))]
mod whep_mediamtx;
#[cfg(all(feature = "whep", feature = "test-hooks"))]
#[cfg(all(feature = "whip", feature = "test-hooks"))]
mod whip_ffmpeg;
