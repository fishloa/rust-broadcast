use std::num::NonZeroUsize;

use broadcast_core::stage::Instant;
use dash_runtime::client::{DashClient, DashClientConfig, Error, FailureClass, Output, ResourceId};
use test_harness::dash::loopback::{HOST, Origin, Req};
use url::Url;

const BOUND_BYTES: usize = 1;

struct Host {
    client: DashClient,
    origin: Origin,
    fetches: usize,
    samples: usize,
}

impl Host {
    fn new(bound: NonZeroUsize) -> Self {
        let url = Url::parse(&format!("http://{HOST}/manifest.mpd")).expect("URL");
        Self {
            client: DashClient::new(DashClientConfig::new(
                url,
                test_harness::dash::dash_config(),
                (test_harness::dash::pull_limits()).with_max_queued_output_bytes(bound),
            )),
            origin: Origin::new(),
            fetches: 0,
            samples: 0,
        }
    }

    fn serve_all(&mut self) {
        let now = Instant::from_micros(0);
        while let Some(action) = self.client.poll(now) {
            self.fetches += 1;
            let req = Req {
                url: action.url().to_string(),
                range: action.byte_range().map(|s| (s.offset(), s.len())),
            };
            let body = self.origin.serve(&req).expect("served").body;
            let Some(id) = action.id() else {
                self.client.on_mpd(&body, now).expect("mpd");
                continue;
            };
            let result = match id {
                ResourceId::Init { .. } => self.client.on_init(id, &body, now),
                ResourceId::Index { .. } => self.client.on_index(id, &body, now),
                _ => self.client.on_segment(id, &body, now),
            };
            if let Err(Error::Rejected {
                id,
                class: FailureClass::Retry { .. },
                ..
            }) = result
            {
                self.client.retry(id, now);
            }
        }
    }

    fn drain(&mut self) -> usize {
        let mut taken = 0;
        while let Some(output) = self.client.next_output() {
            taken += 1;
            if let Output::Samples { samples, .. } = output {
                self.samples += samples.len();
            }
        }
        taken
    }
}

#[test]
fn a_consumer_that_stops_reading_holds_the_queue_at_the_bound_and_issues_no_fetch() {
    let mut open = Host::new(NonZeroUsize::MAX);
    loop {
        open.serve_all();
        if open.drain() == 0 {
            break;
        }
    }
    assert!(open.samples > 0);

    let mut host = Host::new(NonZeroUsize::new(BOUND_BYTES).expect("non-zero"));
    host.serve_all();
    let held = host.client.queued_output_bytes();
    let fetches_while_stalled = host.fetches;
    assert!(held >= BOUND_BYTES);
    assert!(
        fetches_while_stalled < open.fetches,
        "the stall stopped the pull"
    );
    assert!(host.client.poll(Instant::from_micros(0)).is_none());
    assert_eq!(host.client.next_deadline(), None);
    assert_eq!(host.fetches, fetches_while_stalled);

    loop {
        host.serve_all();
        if host.drain() == 0 {
            break;
        }
    }
    assert_eq!((host.fetches, host.samples), (open.fetches, open.samples));
}

#[test]
fn the_overshoot_past_the_bound_is_at_most_the_in_flight_window() {
    let window = test_harness::dash::pull_limits().max_inflight_segments;
    let mut host = Host::new(NonZeroUsize::MAX);
    let now = Instant::from_micros(0);
    let mut handed_out = 0;
    while let Some(action) = host.client.poll(now) {
        let req = Req {
            url: action.url().to_string(),
            range: action.byte_range().map(|s| (s.offset(), s.len())),
        };
        let body = host.origin.serve(&req).expect("served").body;
        let Some(id) = action.id() else {
            host.client.on_mpd(&body, now).expect("mpd");
            continue;
        };
        if let ResourceId::Init { .. } = id {
            host.client.on_init(id, &body, now).expect("init");
        } else {
            handed_out += 1;
        }
    }
    assert!(
        handed_out > 0 && handed_out <= window,
        "{handed_out} of {window}"
    );
}
