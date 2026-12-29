#[macro_use]
#[path = "../support/mod.rs"]
mod support;

mod audit_1484;
mod audit_1484_sources;
mod audit_1492;
mod audit_1492_hls;
mod audit_1492_rtsp;
mod audit_1495;
mod audit_1495_rtsp;
mod audit_1498;
mod audit_1498_hls;
#[cfg(feature = "test-seams")]
mod audit_1498_live;
mod audit_1498_rtsp;
mod audit_r5_discontinuity;
mod audit_r5_liveness;
mod audit_r7_buffer;
mod audit_r7_coverage;
mod audit_r7_init;
mod audit_r7_rtsp;
mod audit_r7_ts;
mod audit_r8_segments;
mod auth;
#[cfg(feature = "test-seams")]
mod buffer;
mod close_keeps_events;
mod config_timeouts;
mod content_encoding;
mod cookies;
#[cfg(feature = "rtsp2")]
mod damage_policy_sources;
mod dash_clock_surface;
mod dash_errors;
mod dash_http;
mod dash_inactivity;
mod dash_live;
mod dash_matrix;
mod dash_muxed;
mod dash_select;
mod dash_source_kind;
mod dash_static;
mod engine_sessions;
mod extra_headers;
mod g6_restart_clears_seg_failures;
mod hevc_rtsp;
mod hls;
mod hls_back_in_time;
mod hls_keys;
mod hls_live_silent;
mod hls_playlist_give_up;
mod hls_renditions;
mod hold_early_release;
mod hold_transparency;
mod input_log;
mod jitter_seed;
mod labels;
mod missed_wakes;
mod mtls;
mod no_clock_guard;
mod opening_burst;
#[cfg(feature = "test-seams")]
mod playout;
mod pts_wrap_session;
mod r5_hls_dropped;
mod r5_hls_join;
mod r5_ts_http_tracks;
mod r6_chunk_invariance;
mod r6_config;
mod r6_hls_containers;
mod r6_hls_fmp4;
mod r6_rtsp_codecs;
#[cfg(feature = "test-seams")]
mod r6_ts_tracks;
mod r6_video_kinds;
mod read_ahead;
#[cfg(feature = "rtsp2")]
mod read_ahead_bound;
mod read_ahead_dash;
mod read_ahead_hls;
mod read_ahead_rtsp;
mod read_ahead_smooth;
mod read_ahead_unplayable;
mod read_size;
mod redirect;
mod redirect_userinfo;
mod relay_mode;
mod rendered_redeclare_start;
mod rtmp;
mod rtmp_mediamtx;
mod rtmp_ping_stall;
mod rtmp_pull;
mod rtp_sdp;
mod rtsp;
#[cfg(feature = "rtsp2")]
mod rtsp2_faults;
#[cfg(feature = "rtsp2")]
mod rtsp2_gstreamer;
#[cfg(feature = "rtsp2")]
mod rtsp2_mediamtx;
#[cfg(feature = "rtsp2")]
mod rtsp2_pause;
#[cfg(feature = "rtsp2")]
mod rtsp2_session;
mod rtsp_avsync;
mod rtsp_chunking;
mod rtsp_clock_offset;
mod rtsp_dts;
mod rtsp_playout;
mod rtsp_pull_golden;
mod rtsp_wire_transcript;
mod rtsp_zero_duration;
mod segment_inactivity;
mod send_sync;
mod server_refused;
mod smooth_outage;
mod smooth_pull;
mod srt;
mod srt_wire;
mod stale_clock;
mod start_gate;
#[macro_use]
#[cfg(feature = "test-seams")]
mod timeline_jump;
mod srt_rejections;
mod tracks_hold_config;
mod ts_http_events;
mod ts_http_wake;
mod udp;
mod vod;
