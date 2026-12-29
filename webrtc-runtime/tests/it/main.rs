mod digest_auth;
mod dtls_fingerprint;
mod golden_http;
mod offer;
mod sdp_builder;
mod secret_hygiene;
#[cfg(feature = "media")]
mod send_sync;
#[cfg(all(feature = "media", feature = "tokio", feature = "test-seams"))]
mod session_driver;
mod session_state;
#[cfg(feature = "media")]
mod srtp_rfc3711_vectors;
#[cfg(feature = "media")]
mod stun_rfc5769_vectors;
mod support;
mod test_seams_is_gated;
#[cfg(all(feature = "media", feature = "test-seams"))]
mod test_seams_timers;
mod whep_round_trip;
#[cfg(feature = "media")]
mod whep_viewer;
mod whip_http_headers;
mod whip_round_trip;
#[cfg(feature = "media")]
mod whip_smoke_pcap_stun;

pub const AUTH_BOUNDS: webrtc_runtime::AuthBounds =
    webrtc_runtime::AuthBounds::for_profile(broadcast_core::Profile::Headend)
        .with_max_replays(1)
        .with_limits(
            broadcast_auth::AuthLimits::for_profile(broadcast_core::Profile::Headend)
                .with_max_cookie_bytes(4096)
                .with_max_cookies(8)
                .with_max_path_bytes(1024)
                .with_max_header_bytes(8192)
                .with_max_challenges(8),
        );
