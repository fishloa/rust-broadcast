#[cfg(all(feature = "whip", feature = "whep", feature = "test-hooks"))]
#[path = "seam_tests/accept_lifecycle.rs"]
#[doc = "Test-only module."]
pub mod accept_lifecycle;
#[cfg(all(feature = "whip", feature = "test-hooks"))]
#[path = "seam_tests/ingest_drive_golden.rs"]
#[doc = "Test-only module."]
pub mod ingest_drive_golden;
#[cfg(all(feature = "whip", feature = "whep", feature = "test-hooks"))]
#[path = "seam_tests/limit_budgets.rs"]
#[doc = "Test-only module."]
pub mod limit_budgets;
#[cfg(all(feature = "whip", feature = "whep", feature = "test-hooks"))]
#[path = "seam_tests/rtmp_read_failure.rs"]
#[doc = "Test-only module."]
pub mod rtmp_read_failure;
#[path = "seam_tests/sdp_session.rs"]
#[cfg(feature = "test-seams")]
#[doc = "Test-only module."]
pub mod sdp_session;
#[cfg(all(feature = "whep", feature = "test-hooks"))]
#[path = "seam_tests/spawn_ownership.rs"]
#[doc = "Test-only module."]
pub mod spawn_ownership;
#[cfg(feature = "test-seams")]
#[path = "seam_tests/srt_url_golden.rs"]
#[doc = "Test-only module."]
pub mod srt_url_golden;
#[cfg(feature = "test-seams")]
#[path = "seam_tests/url_builders.rs"]
#[doc = "Test-only module."]
pub mod url_builders;
#[cfg(all(feature = "whep", feature = "test-hooks"))]
#[path = "seam_tests/whep_http.rs"]
#[doc = "Test-only module."]
pub mod whep_http;
#[cfg(all(feature = "whep", feature = "test-hooks"))]
#[path = "seam_tests/whep_sdp_golden.rs"]
#[doc = "Test-only module."]
pub mod whep_sdp_golden;
#[cfg(all(feature = "whep", feature = "test-hooks"))]
#[path = "seam_tests/whep_session_resource.rs"]
#[doc = "Test-only module."]
pub mod whep_session_resource;
#[cfg(all(feature = "whip", feature = "test-hooks"))]
#[path = "seam_tests/whip_http.rs"]
#[doc = "Test-only module."]
pub mod whip_http;
#[cfg(all(feature = "whip", feature = "test-hooks"))]
#[path = "seam_tests/whip_session_resource.rs"]
#[doc = "Test-only module."]
pub mod whip_session_resource;
#[cfg(all(feature = "whip", feature = "test-hooks"))]
#[path = "seam_tests/whip_whep_sdp.rs"]
#[doc = "Test-only module."]
pub mod whip_whep_sdp;
#[path = "seam_tests/whip_whep_sdp_documents.rs"]
#[cfg(all(feature = "whip", feature = "whep", feature = "test-hooks"))]
#[doc = "Test-only module."]
pub mod whip_whep_sdp_documents;
#[cfg(all(feature = "whip", feature = "test-hooks"))]
#[path = "seam_tests/whip_whep_timers.rs"]
#[doc = "Test-only module."]
pub mod whip_whep_timers;

#[doc = "Test-only module."]
pub mod time_codec;
