//! Play an HLS master playlist through a [`Session`], with the host answering
//! every HTTP request from memory.
//!
//! The session asks for the master playlist, reports the variants it parsed
//! with [`Event::Variants`], fetches the variant it chose, and plays its TS
//! segments. Before the first segment is fetched the host switches to the
//! lower variant with [`Session::select_variant`]. Bodies are delivered the way a host's HTTP
//! stack would: status and headers with [`Session::on_response`], the body with
//! [`Session::on_data`], and the end of the body with [`Session::on_closed`].

mod support;

use std::collections::BTreeMap;

use broadcast_client::{Action, Event, Session};
use broadcast_core::stage::Instant;
use http::{HeaderMap, StatusCode};
use url::Url;

const MASTER: &str = "http://origin.example/live/master.m3u8";

fn now(us: u64) -> Instant {
    Instant::from_micros(us)
}

fn origin() -> BTreeMap<String, Vec<u8>> {
    let master = "#EXTM3U\n\
        #EXT-X-STREAM-INF:BANDWIDTH=800000,CODECS=\"avc1.64001f,mp4a.40.2\"\n\
        low/index.m3u8\n\
        #EXT-X-STREAM-INF:BANDWIDTH=2400000,CODECS=\"avc1.64001f,mp4a.40.2\"\n\
        high/index.m3u8\n";
    let mut files = BTreeMap::new();
    files.insert(MASTER.to_owned(), master.as_bytes().to_vec());
    for rung in ["low", "high"] {
        let base = format!("http://origin.example/live/{rung}/");
        files.insert(
            format!("{base}index.m3u8"),
            test_fixtures::read("hls/ts-hls/index.m3u8"),
        );
        for n in 0..2 {
            files.insert(
                format!("{base}index{n}.ts"),
                test_fixtures::read(&format!("hls/ts-hls/index{n}.ts")),
            );
        }
    }
    files
}

fn serve(
    session: &mut Session,
    files: &BTreeMap<String, Vec<u8>>,
    at: Instant,
    max_requests: Option<usize>,
) -> Vec<String> {
    let mut fetched = Vec::new();
    while max_requests.is_none_or(|max| fetched.len() < max) {
        let Some(action) = session.poll(at) else {
            break;
        };
        if let Action::HttpRequest { conn, url, .. } = action {
            match files.get(url.as_str()) {
                Some(body) => {
                    session.on_response(conn, StatusCode::OK, &HeaderMap::new(), at);
                    session.on_data(conn, body, at);
                }
                None => session.on_response(conn, StatusCode::NOT_FOUND, &HeaderMap::new(), at),
            }
            session.on_closed(conn, None, at);
            fetched.push(url.to_string());
        }
    }
    fetched
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let files = origin();
    let mut session = Session::open(Url::parse(MASTER)?, support::config(), now(0))?;

    let master = serve(&mut session, &files, now(0), Some(1));
    let mut chosen = None;
    while let Some(event) = session.next_event() {
        if let Event::Variants(selection) = event {
            for (i, variant) in selection.variants.iter().enumerate() {
                println!("variant {i}: {:?}", variant.uri.as_ref().map(Url::as_str));
            }
            chosen = Some(selection.chosen);
        }
    }
    println!("fetched {master:?}; the session chose variant {chosen:?}");

    session.select_variant(0, now(1_000))?;
    let played = serve(&mut session, &files, now(1_000), None);
    let samples = std::iter::from_fn(|| session.next_event())
        .filter(|event| matches!(event, Event::Sample { .. }))
        .count();
    println!("after select_variant(0): fetched {played:?}; {samples} samples");
    if chosen != Some(1) || samples == 0 || !played.iter().any(|url| url.contains("/low/index0.ts"))
    {
        return Err("expected the lower variant to play after the switch".into());
    }
    Ok(())
}
