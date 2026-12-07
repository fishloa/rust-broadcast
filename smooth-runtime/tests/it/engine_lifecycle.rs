use smooth_runtime::{Action, Output, SmoothClient, SmoothClientConfig};
use url::Url;

use crate::common::{Host, Reply, fixture, is_ended, now};

#[test]
fn the_lifecycle_accessors_track_a_static_presentation() {
    let mut host = Host::new(SmoothClientConfig::new(
        "http://localhost/Manifest",
        test_harness::isobmff_limits(),
        (test_harness::limits::smooth_tuning())
            .with_max_queued_output_bytes(core::num::NonZeroUsize::MAX),
    ));
    host.serve_dir("av");
    assert!(!host.client.is_started());
    assert!(!host.client.is_live());
    assert!(!host.client.is_ended());
    assert!(!host.client.is_fatal());
    host.run_until(|o| o.iter().any(is_ended));
    assert!(host.client.is_started());
    assert!(host.client.is_ended());
    assert!(!host.client.is_live());
    assert!(!host.client.is_fatal());
    assert_eq!(
        host.client
            .next_deadline()
            .map(broadcast_core::stage::Instant::as_micros),
        None
    );
    assert!(host.client.poll(now(host.now)).is_none());
    assert!(host.client.next_output().is_none());
}

#[test]
fn a_live_presentation_reports_live_and_never_ends() {
    let mut host = Host::new(SmoothClientConfig::new(
        "http://localhost/Manifest",
        test_harness::isobmff_limits(),
        (test_harness::limits::smooth_tuning())
            .with_max_queued_output_bytes(core::num::NonZeroUsize::MAX),
    ));
    host.serve_dir("av");
    let live = String::from_utf8(fixture("av/Manifest"))
        .expect("utf8")
        .replace(
            "Duration=\"30415941\"",
            "Duration=\"30415941\" IsLive=\"TRUE\"",
        );
    host.route("Manifest", vec![Reply::Body(live.into_bytes())]);
    host.run_until(|o| o.iter().any(|o| matches!(o, Output::Tracks(_))));
    assert!(host.client.is_started());
    assert!(host.client.is_live());
    assert!(!host.client.is_ended());
}

#[test]
fn a_new_client_has_nothing_to_emit_before_its_manifest() {
    let mut client = SmoothClient::new(SmoothClientConfig::new(
        "http://localhost/Manifest",
        test_harness::isobmff_limits(),
        (test_harness::limits::smooth_tuning())
            .with_max_queued_output_bytes(core::num::NonZeroUsize::MAX),
    ));
    assert!(matches!(
        client.poll(now(0)),
        Some(Action::FetchManifest { .. })
    ));
    assert!(client.next_output().is_none());
}

#[test]
fn set_manifest_url_rebases_the_next_manifest_fetch() {
    let mut client = SmoothClient::new(SmoothClientConfig::new(
        "http://localhost/Manifest",
        test_harness::isobmff_limits(),
        (test_harness::limits::smooth_tuning())
            .with_max_queued_output_bytes(core::num::NonZeroUsize::MAX),
    ));
    let rebased = Url::parse("http://edge.test/live/Manifest").expect("url");
    client.set_manifest_url(rebased.clone());
    match client.poll(now(0)) {
        Some(Action::FetchManifest { url, .. }) => assert_eq!(url, rebased),
        other => panic!("expected a manifest fetch, got {other:?}"),
    }
}
