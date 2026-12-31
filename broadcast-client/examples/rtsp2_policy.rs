//! Choose the RTSP version of a source, and see what the session says when the server speaks 1.0.
//!
//! With `Rtsp2Preferred` the first bytes on the connection are an `OPTIONS` in RTSP 2.0 that carries no
//! credentials. The scripted server answers in 1.0, the session continues on the same connection in 1.0, and
//! `Event::RtspVersion` says that it did and why. With `Rtsp2Only` the same answer ends the session with
//! `ErrorKind::RtspVersionUnavailable`.

mod support;

use broadcast_client::rtsp_version::{Rtsp2Settings, RtspVersion, RtspVersionPolicy};
use broadcast_client::{Action, ErrorKind, Event, Session};
use broadcast_core::Profile;
use broadcast_core::stage::Instant;
use url::Url;

fn run(policy: RtspVersionPolicy) -> Result<Vec<Event>, Box<dyn std::error::Error>> {
    let config = support::config().with_rtsp_version(policy);
    let mut session = Session::open(
        Url::parse("rtsp://camera.example/live")?,
        config,
        Instant::ZERO,
    )?;
    let mut requests = Vec::new();
    while let Some(action) = session.poll(Instant::ZERO) {
        match action {
            Action::TcpConnect { conn, .. } => session.on_connected(conn, Instant::ZERO),
            Action::Send { conn, bytes } => {
                let text = String::from_utf8_lossy(&bytes).into_owned();
                let first = text.lines().next().unwrap_or_default().to_owned();
                let cseq = text
                    .lines()
                    .find_map(|line| line.strip_prefix("CSeq: "))
                    .unwrap_or("1")
                    .to_owned();
                requests.push(first);
                if requests.len() == 1 {
                    let answer = format!(
                        "RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\nPublic: OPTIONS, DESCRIBE\r\n\r\n"
                    );
                    session.on_data(conn, answer.as_bytes(), Instant::ZERO);
                }
            }
            _ => {}
        }
    }
    println!("sent: {requests:?}");
    let mut events = Vec::new();
    while let Some(event) = session.next_event() {
        events.push(event);
    }
    Ok(events)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let settings = Rtsp2Settings::preset(Profile::Device);

    let events = run(RtspVersionPolicy::Rtsp2Preferred(settings))?;
    let chosen = events.iter().find_map(|event| match event {
        Event::RtspVersion(chosen) => Some(*chosen),
        _ => None,
    });
    println!("preferred: {chosen:?}");
    let downgraded = chosen.is_some_and(|c| c.version == RtspVersion::V1 && c.downgrade);

    let events = run(RtspVersionPolicy::Rtsp2Only(settings))?;
    let refused = events.iter().any(|event| {
        matches!(
            event,
            Event::Error {
                kind: ErrorKind::RtspVersionUnavailable { .. },
                fatal: true
            }
        )
    });
    println!("only: refused = {refused}");

    if !downgraded || !refused {
        return Err("the policies did not behave as documented".into());
    }
    Ok(())
}
