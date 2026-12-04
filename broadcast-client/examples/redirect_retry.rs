//! Follow a redirect and ride out a refused request with a [`Session`].
//!
//! The first request for the stream is answered with `302 Found`; the session
//! issues the next request to the `Location` itself. That request is refused
//! with `503 Service Unavailable` and `Retry-After: 2`; the session reports
//! [`Event::ServerRefused`], asks to be woken with [`Action::WakeAt`], and
//! retries once the host's clock has passed the delay. The third answer carries
//! the stream.

mod support;

use broadcast_client::{Action, Event, Session};
use broadcast_core::stage::Instant;
use http::{HeaderMap, HeaderValue, StatusCode, header};
use url::Url;

const SECOND_US: u64 = 1_000_000;

fn now(us: u64) -> Instant {
    Instant::from_micros(us)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let stream = test_fixtures::read("ts/h264-aac.ts");
    let mut session = Session::open(
        Url::parse("http://origin.example/live.ts")?,
        support::config(),
        now(0),
    )?;

    let mut clock = 0;
    let mut requests = Vec::new();
    let mut wake = None;
    while requests.len() < 3 {
        match session.poll(now(clock)) {
            Some(Action::HttpRequest { conn, url, .. }) => {
                println!("t={clock}us GET {url}");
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
                session.on_response(conn, status, &headers, now(clock));
                if status == StatusCode::OK {
                    session.on_data(conn, &stream, now(clock));
                }
                requests.push(url);
            }
            Some(Action::WakeAt(at)) => wake = Some(at),
            Some(_) => {}
            None => {
                let at = wake
                    .take()
                    .ok_or("the session neither requested nor slept")?;
                clock = at.as_micros();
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
    println!("{refused} refusal(s), {samples} samples, retried at t={clock}us");
    if requests[1].path() != "/edge/live.ts"
        || refused != 1
        || clock < 2 * SECOND_US
        || samples == 0
    {
        return Err("expected the redirect, one refusal and a delayed retry".into());
    }
    Ok(())
}
