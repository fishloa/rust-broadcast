//! A playlist reload that keeps failing is given up on at the caller's
//! `hls_bounds.max_playlist_failures`; a live source the caller wants kept
//! alive passes `u32::MAX` and retries for as long as it runs.

use crate::support;

use broadcast_client::{ErrorKind, Event};
use support::hls_host::{Host, Reply, TS_PLAYLIST_URL, hls_config, status_only};

const LIMIT: u32 = 3;
const STEPS: usize = 2000;
const STATUS_UNAVAILABLE: u16 = 503;

fn fatal_playlist_errors(events: &[Event]) -> Vec<Option<u16>> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::Error {
                kind: ErrorKind::PlaylistFetchFailed { status },
                fatal: true,
            } => Some(status.map(|s| s.as_u16())),
            _ => None,
        })
        .collect()
}

#[test]
fn a_playlist_that_keeps_failing_ends_the_session_at_the_callers_limit() {
    let mut config = hls_config();
    config.hls_bounds.max_playlist_failures =
        broadcast_net::backoff::RetryLimit::AtMost(core::num::NonZeroU32::new(LIMIT).unwrap());
    let mut h = Host::new(TS_PLAYLIST_URL, config);
    h.route(
        TS_PLAYLIST_URL,
        vec![status_only(STATUS_UNAVAILABLE); LIMIT as usize + 4],
    );
    h.run_until(|_| false, STEPS);

    assert_eq!(
        fatal_playlist_errors(&h.events),
        vec![Some(STATUS_UNAVAILABLE)],
        "{:?}",
        h.events
    );
    assert_eq!(
        h.hits(TS_PLAYLIST_URL),
        LIMIT as usize,
        "no request after the last allowed failure"
    );
}

#[test]
fn an_unlimited_playlist_bound_retries_past_the_limit() {
    let mut config = hls_config();
    config.hls_bounds.max_playlist_failures = broadcast_net::backoff::RetryLimit::Forever;
    let mut h = Host::new(TS_PLAYLIST_URL, config);
    h.route(
        TS_PLAYLIST_URL,
        vec![status_only(STATUS_UNAVAILABLE); LIMIT as usize + 4],
    );
    h.run_until(|_| false, STEPS);

    assert!(
        fatal_playlist_errors(&h.events).is_empty(),
        "{:?}",
        h.events
    );
    assert!(h.hits(TS_PLAYLIST_URL) > LIMIT as usize);
}

#[test]
fn a_good_playlist_between_failures_restarts_the_count() {
    let mut config = hls_config();
    config.hls_bounds.max_playlist_failures =
        broadcast_net::backoff::RetryLimit::AtMost(core::num::NonZeroU32::new(2).unwrap());
    let mut h = Host::new(TS_PLAYLIST_URL, config);
    let good = Reply::Ok(support::hls_host::ts_playlist());
    h.route(
        TS_PLAYLIST_URL,
        vec![
            status_only(STATUS_UNAVAILABLE),
            good.clone(),
            status_only(STATUS_UNAVAILABLE),
            good.clone(),
            good,
        ],
    );
    h.run_until(|_| false, STEPS);

    assert!(
        fatal_playlist_errors(&h.events).is_empty(),
        "{:?}",
        h.events
    );
}
