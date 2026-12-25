//! Play a static (on-demand) MPEG-DASH presentation through a [`Session`],
//! with the host answering every HTTP request from a committed fixture
//! directory.
//!
//! A `.mpd` URL selects the DASH source. The session fetches the MPD, then the
//! initialisation segment and the media segments of the chosen video and audio
//! Representations, and delivers their samples as [`Event::Sample`]s. The host
//! answers each [`Action::HttpRequest`] and sleeps until the
//! earliest [`Action::WakeAt`] when the session has nothing to ask for yet.

mod support;

use std::collections::BTreeSet;

use broadcast_client::{Action, Event, Session};
use broadcast_core::stage::Instant;
use http::{HeaderMap, StatusCode};
use url::Url;

const FIXTURE_DIR: &str = "dash/segmentlist";

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut session = Session::open(
        Url::parse("http://origin.example/vod/list.mpd")?,
        support::config(),
        Instant::from_micros(0),
    )?;

    let mut clock = Instant::from_micros(0);
    let mut requests = 0usize;
    let mut tracks = 0usize;
    let mut samples = 0usize;
    let mut wakes = BTreeSet::new();
    loop {
        while let Some(action) = session.poll(clock) {
            match action {
                Action::HttpRequest { conn, url, .. } => {
                    requests += 1;
                    let name = url
                        .path_segments()
                        .and_then(|mut s| s.next_back())
                        .unwrap_or("");
                    let body = test_fixtures::read(&format!("{FIXTURE_DIR}/{name}"));
                    session.on_response(conn, StatusCode::OK, &HeaderMap::new(), clock);
                    session.on_data(conn, &body, clock);
                    session.on_closed(conn, None, clock);
                }
                Action::WakeAt(at) => {
                    wakes.insert(at);
                }
                _ => {}
            }
        }
        let mut ended = false;
        while let Some(event) = session.next_event() {
            match event {
                Event::Tracks(set) => tracks = set.len(),
                Event::Sample { .. } => samples += 1,
                Event::Status(broadcast_client::Status::Ended) => ended = true,
                _ => {}
            }
        }
        match wakes.pop_first() {
            Some(at) if !ended => clock = at,
            _ => break,
        }
    }
    println!("{requests} requests, {tracks} tracks, {samples} samples");
    if tracks != 2 || samples == 0 {
        return Err("expected the video and audio Representations to play".into());
    }
    Ok(())
}
