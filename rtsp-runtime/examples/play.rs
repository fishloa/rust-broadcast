//! Plays from an RTSP URL, choosing the version: `rtsp_runtime::auto::drive::AsyncAutoClient` with
//! a policy that allows 2.0 probes the server, plays 2.0 when it answers in 2.0 and 1.0 otherwise.
//!
//! `cargo run -p rtsp-runtime --example play -- rtsp://host:port/path [seconds]`

use std::time::{Duration, Instant};

use broadcast_core::Profile;
use rtsp_runtime::auto::drive::AsyncAutoClient;
use rtsp_runtime::auto::version::{Rtsp2Settings, RtspVersionPolicy};
use rtsp_runtime::auto::{AutoConfig, AutoEvent};
use rtsp_runtime::sdp::SdpDescription;
use rtsp_runtime::v1::{Bounds, Timings};
use rtsp_runtime::{Method, PlayPlan, RtspLimits};
use tokio::net::TcpStream;
use url::Url;

type Failure = Box<dyn std::error::Error>;

fn transport(channel: u8) -> Result<rtsp_runtime::Transport, Failure> {
    Ok(rtsp_runtime::Transport::parse(&format!(
        "RTP/AVP/TCP;unicast;interleaved={channel}-{}",
        channel + 1
    ))?)
}

#[tokio::main]
async fn main() -> Result<(), Failure> {
    let mut args = std::env::args().skip(1);
    let url = Url::parse(&args.next().unwrap_or_else(|| {
        eprintln!("usage: play <rtsp-url> [seconds]");
        std::process::exit(2);
    }))?;
    let seconds: u64 = args.next().map_or(Ok(5), |s| s.parse())?;
    let host = url.host_str().ok_or("no host")?.to_owned();
    let port = url.port().unwrap_or(rtsp_runtime::RTSP_DEFAULT_PORT);
    let profile = Profile::Device;
    let config = AutoConfig {
        server: url.clone(),
        tls: url.scheme() == "rtsps",
        limits: RtspLimits::for_profile(profile),
        timings: Timings::for_profile(profile),
        bounds: Bounds::for_profile(profile),
        policy: RtspVersionPolicy::Rtsp2Preferred(Rtsp2Settings::preset(profile)),
        known: None,
        again: None,
    };
    let target = format!("{host}:{port}");
    let dial: rtsp_runtime::auto::drive::Dial<TcpStream> = Box::new(move || {
        let target = target.clone();
        Box::pin(async move { TcpStream::connect(target).await })
    });
    let mut client = AsyncAutoClient::connect(config, dial).await?;

    let answer = client.describe(url.as_str()).await?;
    let sdp_text = core::str::from_utf8(answer.body())?;
    let plan = PlayPlan::from_description(
        &url,
        answer.content_base(),
        None,
        SdpDescription::parse(sdp_text)?,
        0,
        16,
        |_, _| true,
    )?;
    let controls = answer
        .controls(&plan, &url, sdp_text.len().max(1))
        .ok_or("the description's controls cannot be read")?;
    let mut setup = Vec::new();
    for (index, stream) in controls.streams.iter().enumerate() {
        let Some(stream) = stream else { continue };
        let channel = u8::try_from(index * 2).map_err(|_| "too many streams")?;
        let setup_answer = client
            .setup(
                stream.as_str(),
                &transport(channel)?,
                (channel, channel + 1),
            )
            .await?;
        if setup_answer.transport().is_none() {
            return Err("the server chose no interleaved transport".into());
        }
        setup.push(stream.to_string());
    }
    println!("{} stream(s) set up", setup.len());
    let play = client.play(controls.aggregate.as_str()).await?;
    println!("PLAY: {}", play.status());

    let until = Instant::now() + Duration::from_secs(seconds);
    let mut media = 0usize;
    while Instant::now() < until {
        let event = tokio::time::timeout(Duration::from_millis(200), client.next_event()).await;
        match event {
            Ok(Ok(Some(AutoEvent::Media(frame)))) => {
                media += 1;
                if media <= 3 {
                    println!(
                        "media: channel {} {} bytes",
                        frame.channel,
                        frame.payload.len()
                    );
                }
            }
            Ok(Ok(Some(AutoEvent::VersionChosen(chosen)))) => {
                println!(
                    "version: {} ({}) downgrade={}",
                    chosen.version.name(),
                    chosen.reason.name(),
                    chosen.downgrade
                );
            }
            Ok(Ok(Some(AutoEvent::Disconnected { again, .. }))) => {
                println!("disconnected again={again:?}");
                break;
            }
            Ok(Ok(Some(_))) | Err(_) => {}
            Ok(Ok(None)) => break,
            Ok(Err(error)) => return Err(error.into()),
        }
    }
    println!("{media} media frame(s) in {seconds} s");
    client
        .teardown(Method::Teardown.name(), &controls.aggregate)
        .await?;
    Ok(())
}
