//! Follow a redirect and ride out a refused request with a [`Session`].
//!
//! The first request for the stream is answered with `302 Found`; the session
//! issues the next request to the `Location` itself. That request is refused
//! with `503 Service Unavailable` and `Retry-After: 2`; the session reports
//! [`Event::ServerRefused`], asks to be woken with [`Action::WakeAt`], and
//! retries once the host's clock has passed the delay. The third answer carries
//! the stream.

mod support;

use std::collections::BTreeSet;

use broadcast_client::{Action, Event, Session};
use broadcast_core::stage::Instant;
use http::{HeaderMap, HeaderValue, StatusCode, header};
use url::Url;

const RETRY_AFTER_US: u64 = 2_000_000;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let stream = test_fixtures::read("ts/h264-aac.ts");
    let mut session = Session::open(
        Url::parse("http://origin.example/live.ts")?,
        support::config(),
        Instant::ZERO,
    )?;

    let mut clock = Instant::ZERO;
    let mut requests = Vec::new();
    let mut wakes = BTreeSet::new();
    while requests.len() < 3 {
        match session.poll(clock) {
            Some(Action::HttpRequest { conn, url, .. }) => {
                println!("t={}us GET {url}", clock.as_micros());
                let mut headers = HeaderMap::new();
                let status = match requests.len() {
                    0 => {
                        headers.insert(header::LOCATION, HeaderValue::from_static("/edge/live.ts"));
                        StatusCode::FOUND
                    }
                    1 => {
                        headers.insert(header::RETRY_AFTER, HeaderValue::from_static("2"));
                        StatusCode::SERVICE_UNAVAILABLE
                    }
                    _ => StatusCode::OK,
                };
                session.on_response(conn, status, &headers, clock);
                if status == StatusCode::OK {
                    session.on_data(conn, &stream, clock);
                }
                requests.push(url);
            }
            Some(Action::WakeAt(at)) => {
                wakes.insert(at);
            }
            Some(_) => {}
            None => {
                clock = wakes
                    .pop_first()
                    .ok_or("the session neither requested nor slept")?;
            }
        }
    }

    let mut refused = 0;
    let mut samples = 0;
    while let Some(event) = session.next_event() {
        match event {
            Event::ServerRefused { .. } => refused += 1,
            Event::Sample { .. } => samples += 1,
            _ => {}
        }
    }
    println!(
        "{refused} refusal(s), {samples} samples, retried at t={}us",
        clock.as_micros()
    );
    if requests[1].path() != "/edge/live.ts"
        || refused != 1
        || clock.as_micros() < RETRY_AFTER_US
        || samples == 0
    {
        return Err("expected the redirect, one refusal and a delayed retry".into());
    }
    Ok(())
}
