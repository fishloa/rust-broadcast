//! RTSP 2.0 (RFC 7826) over the shared tokio driver: a `v2::Client` plays a stream from an
//! RTSP 2.0 server through `broadcast_net::driver::Driver`, which owns the socket and the clock.
//!
//! ```text
//! cargo run -p rtsp-runtime --example v2_server --features rtsp2 -- 127.0.0.1:8554
//! cargo run -p rtsp-runtime --example v2_driver --features rtsp2,tokio -- rtsp://127.0.0.1:8554/tone
//! ```
//!
//! Without an address the example plays from `v2_server` started in a thread of its own on a
//! free port, and ends when ten media frames arrived. Any RTSP 2.0 server at an address works
//! too (`gst-rtsp-server`, where installed).

use std::time::Duration;

use broadcast_core::Profile;
use broadcast_core::stage::Instant;
use broadcast_net::driver::{Driver, DriverConfig, DriverError, Step};
use rtsp_runtime::StatusCode;
use rtsp_runtime::sdp::SdpDescription;
use rtsp_runtime::v2::{
    AcceptRanges, Client, ClientConfig, DescribeRequest, Event, InterleavedChannels, Interval,
    NptTime, PlayRequest, RangeFormat, RtpProfile, Rtsp2Limits, Rtsp2Timings, Security, SessionKey,
    SetupRequest, Startup, TimeRange, TransportOffer, TransportSpec,
};
use tokio::net::TcpStream;
use url::Url;

type Failure = Box<dyn std::error::Error>;

/// What the host asked for and got: the one state that drives the requests in order.
#[derive(Default)]
struct Host {
    described: bool,
    tracks: Vec<Url>,
    session: Option<SessionKey>,
    setup_sent: bool,
    setup_done: bool,
    play_sent: bool,
    media: usize,
}

impl Host {
    fn act(&mut self, client: &mut Client, url: &Url, aggregate: &Url, now: Instant) {
        if !self.described {
            let _ = client.describe(url, DescribeRequest::new(), now);
            self.described = true;
            return;
        }
        if self.session.is_none()
            && !self.tracks.is_empty()
            && let Ok(session) = client.open(Startup::Sequential)
        {
            self.session = Some(session);
        }
        let Some(session) = self.session else {
            return;
        };
        if self.setup_sent && !self.setup_done {
            return;
        }
        if !self.setup_sent {
            let Some(uri) = self.tracks.first().cloned() else {
                return;
            };
            let channels = InterleavedChannels::new(0, 1).expect("interleaved channels");
            let spec = TransportSpec::interleaved(RtpProfile::Avp, channels);
            let offer = TransportOffer::new([spec]).expect("a transport offer");
            let formats = AcceptRanges::new([RangeFormat::Npt]).expect("an accept range");
            if client
                .setup(session, &uri, SetupRequest::new(offer, formats), now)
                .is_ok()
            {
                self.setup_sent = true;
            }
            return;
        }
        if self.setup_done && !self.play_sent {
            let live = PlayRequest::new().with_range(TimeRange::Npt(Interval::From(NptTime::Now)));
            if client.play(session, aggregate, live, now).is_ok() {
                self.play_sent = true;
            }
        }
    }

    fn observe(&mut self, event: Event) -> bool {
        match event {
            Event::Response {
                request,
                method,
                answer,
                ..
            } => {
                println!("{method:?} answered {}", answer.status().code());
                if method == rtsp_runtime::Method::Setup && answer.status() == StatusCode::Ok {
                    self.setup_done = true;
                }
                if method == rtsp_runtime::Method::Describe
                    && answer.status() == StatusCode::Ok
                    && let Ok(text) = core::str::from_utf8(answer.body())
                    && let Ok(sdp) = SdpDescription::parse(text)
                {
                    let aggregate_control = sdp
                        .attributes
                        .iter()
                        .find(|a| a.name == "control")
                        .and_then(|a| a.value.as_deref());
                    for media in &sdp.medias {
                        let control = media
                            .attributes
                            .iter()
                            .find(|a| a.name == "control")
                            .and_then(|a| a.value.as_deref());
                        if let Some(uri) = answer.control_uri(control) {
                            self.tracks.push(uri);
                        }
                    }
                    let _ = aggregate_control;
                }
                let _ = request;
            }
            Event::Media { .. } => {
                self.media += 1;
                println!("media frame {}", self.media);
                return self.media >= 10;
            }
            Event::Disconnected(reason) => {
                println!("disconnected: {}", reason.name());
                return true;
            }
            Event::Interim { status, .. } => println!("interim {}", status.code()),
            _ => {}
        }
        false
    }
}

#[path = "v2_server.rs"]
mod v2_server;

/// The server example is a program of its own; included here as a module, its own entry points
/// and the tests' helpers (`watch`, `PATIENCE`) are not called, so they are named to count as
/// used under `-D warnings`.
fn keep_the_server_example_whole() {
    let _ = std::hint::black_box((
        &v2_server::GRACE,
        v2_server::demonstrate as fn() -> _,
        v2_server::main as fn() -> _,
        &v2_server::common::PATIENCE,
        v2_server::common::watch as fn(_) -> _,
    ));
}

#[tokio::main]
async fn main() -> Result<(), Failure> {
    keep_the_server_example_whole();
    let (url, mut server) = match std::env::args().nth(1) {
        Some(text) => (Url::parse(&text)?, None),
        None => {
            let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
            let address = listener.local_addr()?;
            let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let flag = std::sync::Arc::clone(&done);
            let handle = std::thread::spawn(move || {
                let _ = v2_server::serve(
                    &listener,
                    v2_server::SESSION_TIMEOUT,
                    Duration::ZERO,
                    || flag.load(std::sync::atomic::Ordering::Relaxed),
                );
            });
            (
                Url::parse(&format!("rtsp://{address}/tone"))?,
                Some((handle, done)),
            )
        }
    };
    let aggregate = Url::parse(&format!("{}/", url.as_str().trim_end_matches('/')))?;
    let mut client = Client::new(ClientConfig::new(
        &url,
        Rtsp2Limits::for_profile(Profile::Device),
        Rtsp2Timings::rfc7826(),
    )?);
    client.on_connected(Security::Plain, Instant::ZERO)?;
    let address = (
        url.host_str().unwrap_or("127.0.0.1"),
        url.port().unwrap_or(554),
    );
    let stream = TcpStream::connect(address).await?;
    let mut driver = Driver::new(
        stream,
        client,
        DriverConfig::for_profile(Profile::Device).with_write(Duration::from_secs(10)),
    );
    let mut host = Host::default();
    let started = tokio::time::Instant::now();
    loop {
        let now = driver.now();
        host.act(driver.engine_mut(), &url, &aggregate, now);
        let step = tokio::time::timeout(Duration::from_secs(30), driver.step()).await;
        match step {
            Err(_) => return Err("the play takes too long".into()),
            Ok(Err(DriverError::Io(error))) => return Err(error.into()),
            Ok(Err(DriverError::WriteTimeout)) => return Err("the server stopped reading".into()),
            Ok(Err(other)) => return Err(format!("{other}").into()),
            Ok(Ok(Step::Over)) => break,
            Ok(Ok(_)) => {}
        }
        while let Some(event) = driver.engine_mut().next_event() {
            if host.observe(event) {
                println!("played {} media frames", host.media);
                break;
            }
        }
        if host.media >= 10 || started.elapsed() > Duration::from_secs(30) {
            break;
        }
    }
    if let Some((handle, done)) = server.take() {
        done.store(true, std::sync::atomic::Ordering::Relaxed);
        let _ = handle.join();
    }
    Ok(())
}
