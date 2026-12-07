use std::num::NonZeroUsize;

use smooth_runtime::{Action, Output, SmoothClient, SmoothClientConfig};

use crate::common::{fixture, manifest_url, now};

fn body(stream: usize, start: u64) -> Vec<u8> {
    match stream {
        0 => fixture(&format!("av/QualityLevels(64528)/Fragments(video={start})")),
        _ => fixture(&format!("av/QualityLevels(98429)/Fragments(audio={start})")),
    }
}

fn start(bound: NonZeroUsize) -> SmoothClient {
    let config = SmoothClientConfig::new(
        "http://localhost/Manifest",
        test_harness::isobmff_limits(),
        (test_harness::limits::smooth_tuning())
            .with_max_queued_output_bytes(core::num::NonZeroUsize::MAX),
    )
    .with_manifest_url(manifest_url())
    .with_max_queued_output_bytes(bound);
    let mut client = SmoothClient::new(config);
    let Some(Action::FetchManifest { id, .. }) = client.poll(now(0)) else {
        panic!("the first action is the manifest fetch");
    };
    client.on_manifest(id, &fixture("av/Manifest"), now(0));
    client
}

fn serve_until_quiet(client: &mut SmoothClient, fetches: &mut usize) {
    while let Some(action) = client.poll(now(0)) {
        let Action::FetchFragment {
            id, stream, start, ..
        } = action
        else {
            panic!("unexpected action {action:?}");
        };
        *fetches += 1;
        client.on_fragment(id, &body(stream.get(), start), now(0));
    }
}

fn drain(client: &mut SmoothClient) -> usize {
    let mut samples = 0;
    while let Some(output) = client.next_output() {
        samples += usize::from(matches!(output, Output::Sample { .. }));
    }
    samples
}

#[test]
fn a_consumer_that_stops_reading_holds_the_queue_at_the_bound_and_issues_no_fetch() {
    let mut open = start(NonZeroUsize::MAX);
    let (mut all_fetches, mut all_samples) = (0, 0);
    loop {
        serve_until_quiet(&mut open, &mut all_fetches);
        let drained = drain(&mut open);
        all_samples += drained;
        if drained == 0 && open.poll(now(0)).is_none() {
            break;
        }
    }

    let bound = NonZeroUsize::new(10_000).expect("non-zero");
    let mut client = start(bound);
    let mut fetches = 0;
    serve_until_quiet(&mut client, &mut fetches);
    let held = client.queued_output_bytes();
    assert!(
        client.poll(now(0)).is_none(),
        "a full queue asks for no fetch"
    );
    assert_eq!(
        client
            .next_deadline()
            .map(broadcast_core::stage::Instant::as_micros),
        None,
        "and sets no deadline to spin on"
    );
    assert!(fetches < all_fetches, "{fetches} of {all_fetches} fetches");
    assert!(held >= 10_000);

    let mut samples = 0;
    let mut rounds = 0;
    loop {
        samples += drain(&mut client);
        let before = fetches;
        serve_until_quiet(&mut client, &mut fetches);
        rounds += 1;
        if fetches == before {
            break;
        }
    }
    samples += drain(&mut client);
    assert!(rounds > 1);
    assert_eq!((fetches, samples), (all_fetches, all_samples));
}
