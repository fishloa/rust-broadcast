//! An RTSP 2.0 client (RFC 7826) that sets up two streams and plays them in one round trip, against a
//! server played by this program: no socket and no clock.
//!
//! `cargo run -p rtsp-runtime --example v2_client --features rtsp2`

use core::time::Duration;

use broadcast_core::Profile;
use broadcast_core::stage::Instant;
use rtsp_runtime::sdp::SdpDescription;
use rtsp_runtime::v2::{
    AcceptRanges, Action, Client, ClientConfig, DescribeRequest, Event, InterleavedChannels,
    Interval, NptTime, PlayRequest, RangeFormat, RtpProfile, Rtsp2Limits, Rtsp2Timings, Security,
    SetupRequest, Startup, TimeRange, TransportOffer, TransportSpec,
};
use rtsp_runtime::{InterleavedFrame, Method};
use url::Url;

type Failure = Box<dyn std::error::Error>;

const SDP: &str = "v=0\r\no=- 1 1 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\na=control:*\r\n\
    m=video 0 RTP/AVP 96\r\na=control:video\r\nm=audio 0 RTP/AVP 0\r\na=control:audio\r\n";

/// What a server would say to one request.
fn server(request: &str) -> Vec<u8> {
    let header = |name: &str| {
        let line = request.lines().find(|line| line.starts_with(name));
        line.and_then(|line| line.split_once(": ")).map(|(_, v)| v)
    };
    let cseq = header("CSeq").unwrap_or_default();
    let more = match request.split(' ').next() {
        Some("DESCRIBE") => format!(
            "Content-Base: rtsp://example.com/movie/\r\nContent-Type: application/sdp\r\n\
             Content-Length: {}\r\n\r\n{SDP}",
            SDP.len()
        ),
        Some("SETUP") => format!(
            "Session: Kx3dV8tQpL;timeout=30\r\nTransport: {}\r\nAccept-Ranges: npt\r\n\
             Media-Properties: Random-Access=1.0, Immutable, Unlimited\r\n\r\n",
            header("Transport").unwrap_or_default()
        ),
        Some("PLAY") => {
            "Session: Kx3dV8tQpL\r\nRange: npt=0-60\r\nSeek-Style: RAP\r\n\r\n".to_owned()
        }
        Some("TEARDOWN") => "\r\n".to_owned(),
        _ => "Session: Kx3dV8tQpL\r\n\r\n".to_owned(),
    };
    let mut bytes = format!("RTSP/2.0 200 OK\r\nCSeq: {cseq}\r\n{more}").into_bytes();
    if request.starts_with("PLAY") {
        for channel in [0, 2] {
            let packet = InterleavedFrame::slice_to_bytes(channel, &[0x80, 96, 0, 1]);
            bytes.extend(packet.unwrap_or_default());
        }
    }
    bytes
}

/// Writes what the client wants written, and reads the answers.
fn exchange(client: &mut Client, now: Instant) -> Result<(), Failure> {
    let mut received = Vec::new();
    while let Some(action) = client.poll(now) {
        match action {
            Action::Send(bytes) => {
                let request = String::from_utf8(bytes.into_bytes())?;
                println!("-> {}", request.lines().next().unwrap_or_default());
                // The rest are the client's own answers.
                if !request.starts_with("RTSP/") {
                    received.extend(server(&request));
                }
            }
            other => println!("-> {other:?}"),
        }
    }
    client.on_data(&received, now)?;
    Ok(())
}

fn main() -> Result<(), Failure> {
    // Every bound comes from the caller: a preset, and what the application changes about it.
    let limits = Rtsp2Limits::for_profile(Profile::Device).with_max_sessions(1);
    let url = Url::parse("rtsp://example.com/movie")?;
    let mut client = Client::new(ClientConfig::new(&url, limits, Rtsp2Timings::rfc7826())?);
    let mut now = Instant::from_millis(0);
    client.on_connected(Security::Plain, now)?;

    let request = DescribeRequest::new().with_accept("application/sdp")?;
    client.describe(&url, request, now)?;
    exchange(&mut client, now)?;
    let Some(Event::Response { answer, .. }) = client.next_event() else {
        return Err("no description".into());
    };
    let sdp = SdpDescription::parse(core::str::from_utf8(answer.body())?)?;
    let control = |attribute: Option<Option<&str>>| answer.control_uri(attribute.flatten());
    let aggregate = control(sdp.get_first_attribute_value("control")).ok_or("no aggregate")?;

    // All of these go out before the first answer comes back.
    let session = client.open(Startup::Pipelined)?;
    let mut channel = 0;
    for media in &sdp.medias {
        let attribute = media.attributes.iter().find(|a| a.name == "control");
        let stream = control(attribute.map(|a| a.value.as_deref())).ok_or("another server")?;
        let channels = InterleavedChannels::new(channel, channel + 1)?;
        let offer = TransportOffer::new([TransportSpec::interleaved(RtpProfile::Avp, channels)])?;
        let formats = AcceptRanges::new([RangeFormat::Npt])?;
        client.setup(session, &stream, SetupRequest::new(offer, formats), now)?;
        channel += 2;
    }
    let from_start = TimeRange::Npt(Interval::From(NptTime::at(Duration::ZERO)?));
    let request = PlayRequest::new().with_range(from_start);
    client.play(session, &aggregate, request, now)?;
    exchange(&mut client, now)?;

    while let Some(event) = client.next_event() {
        match event {
            // Each request has its own outcome: a stream that failed does not stop the others.
            Event::Response { method, answer, .. } => {
                println!(
                    "<- {method}: {} {}",
                    answer.status().code(),
                    answer.reason()
                );
                if method == Method::Play {
                    println!("   playing {:?}", answer.range().map(ToString::to_string));
                }
            }
            Event::Media { frame, owner, .. } => {
                let stream = owner.as_ref().map(|owner| owner.uri().as_str());
                println!("<- {} bytes for {stream:?}", frame.payload.len());
            }
            Event::Damage(damage) => println!("<- left out: {damage:?}"),
            other => println!("<- {other:?}"),
        }
    }

    // The session needs a sign of life at half its timeout.
    let due = client.next_deadline().ok_or("nothing is due")?;
    println!("next keep-alive after {:?}", due.since_epoch());
    now = due;
    client.on_deadline(now);
    exchange(&mut client, now)?;

    // The server has something to say: the media has ended, and it goes away in 60 seconds. The client
    // answers by itself.
    let end = "PLAY_NOTIFY rtsp://example.com/movie/ RTSP/2.0\r\nCSeq: 1\r\nSession: Kx3dV8tQpL\r\n\
        Notify-Reason: end-of-stream\r\nRequest-Status: cseq=3 status=200 reason=\"OK\"\r\n\
        Range: npt=-60\r\nRTP-Info: url=\"video\" ssrc=0D12F123:seq=14783\r\n\r\n";
    let move_on = "REDIRECT rtsp://example.com/movie/ RTSP/2.0\r\nCSeq: 2\r\nSession: Kx3dV8tQpL\r\n\
        Location: rtsp://b.example.com/movie/\r\nDate: Thu, 24 Dec 2026 12:00:00 GMT\r\n\
        Terminate-Reason: Server-Admin;time=20261224T120100Z\r\n\r\n";
    client.on_data(end.as_bytes(), now)?;
    client.on_data(move_on.as_bytes(), now)?;
    exchange(&mut client, now)?;
    while let Some(event) = client.next_event() {
        match event {
            Event::Notified { notification, .. } => {
                let range = notification.range().map(ToString::to_string);
                println!("<- {}: {range:?}", notification.reason());
            }
            // Whether to go there, and with which credentials, is for the application to say.
            Event::Redirected { redirect, .. } => {
                let location = redirect.location().map(|location| location.as_str());
                println!("<- moves to {location:?}, {:?}", redirect.due());
            }
            _ => {}
        }
    }

    // This application leaves at once. Otherwise the client does so when the time comes.
    client.teardown(session, &aggregate, now)?;
    exchange(&mut client, now)?;
    while let Some(event) = client.next_event() {
        if let Event::SessionEnded { reason, .. } = event {
            println!("session over: {reason}");
        }
    }
    Ok(())
}
