//! The client side of RFC 7826 App. A.1, A.2, A.4 and A.5: fed the server's messages as the RFC
//! prints them, the engine writes the client's.
//!
//! Requests are compared by method, URI and the value of every header. What the RFC has wrong is in
//! the server's messages, and is pinned as the reports it causes.

use core::time::Duration;

use broadcast_core::damage::DamageKind;
use rtsp_runtime::Method;
use rtsp_runtime::sdp::SdpDescription;
use rtsp_runtime::v2::{
    AcceptRanges, Address, AddressPair, Answer, CSeq, ClientConfig, DescribeRequest, Event,
    FeatureTag, HeaderLimits, Host as AddressHost, InterleavedChannels, Interval, NptTime,
    PipelineId, PlayRequest, RangeFormat, Reading, Require, RtpProfile, Security, SeekStyle,
    SessionState, SetupRequest, SmpteRange, SmpteRate, SmpteTime, Startup, TimeRange,
    TransportOffer, TransportSpec,
};
use url::Url;

use super::appendix::{Message, appendix_a};
use super::host::{Host, Sent, config, uri};

const CLIENT_NAME: &str = "PhonyClient/1.2";
const PIPELINE: u32 = 7654;

/// The messages of one section, read as they are needed.
struct Script {
    messages: std::vec::IntoIter<Message>,
}

fn script(section: &str) -> Option<Script> {
    let mut messages = appendix_a("rtsp-runtime v2 client")?;
    messages.retain(|message| message.section == section);
    Some(Script {
        messages: messages.into_iter(),
    })
}

impl Script {
    fn next(&mut self) -> Message {
        self.messages.next().expect("another message")
    }

    /// The next request, which the client must have written.
    fn expect(&mut self, sent: &Sent) {
        let want = self.next();
        let line = format!("{} {} RTSP/2.0", sent.method, sent.uri);
        assert_eq!(line, want.start_line);
        let mut names: Vec<_> = want.headers.iter().map(|(n, _)| n.to_lowercase()).collect();
        let mut got: Vec<_> = sent.headers.iter().map(|(n, _)| n.to_lowercase()).collect();
        names.sort();
        got.sort();
        assert_eq!(got, names, "{line}");
        for (name, value) in &want.headers {
            let sent = sent.header(name).unwrap();
            assert_eq!(meaning(name, sent), meaning(name, value), "{line}: {name}");
        }
        assert!(sent.body.is_empty());
    }

    /// The next response, given to the client.
    fn answer(&mut self, host: &mut Host) {
        let message = self.next();
        assert!(
            message.start_line.starts_with("RTSP/"),
            "{}",
            message.start_line
        );
        host.receive(wire(&message));
    }
}

fn wire(message: &Message) -> Vec<u8> {
    let mut text = format!("{}\r\n", message.start_line);
    for (name, value) in &message.headers {
        text.push_str(&format!("{name}:{value}\r\n"));
    }
    text.push_str("\r\n");
    for line in &message.body {
        text.push_str(&format!("{line}\r\n"));
    }
    text.into_bytes()
}

/// A header value as the typed value it stands for.
fn meaning(name: &str, value: &str) -> String {
    let limits = HeaderLimits::for_profile(broadcast_core::Profile::Device);
    macro_rules! typed {
        ($ty:ty) => {
            format!(
                "{:?}",
                <$ty>::parse(value, &limits, Reading::Strict).unwrap()
            )
        };
    }
    match name {
        "CSeq" => typed!(CSeq),
        "Transport" => typed!(TransportOffer),
        "Accept-Ranges" => typed!(AcceptRanges),
        "Require" => typed!(Require),
        "Range" => typed!(TimeRange),
        "Seek-Style" => typed!(SeekStyle),
        "Session" => typed!(rtsp_runtime::v2::Session),
        "Pipelined-Requests" => typed!(PipelineId),
        "User-Agent" | "Accept" => value.trim().to_owned(),
        other => panic!("no meaning for {other}"),
    }
}

fn phony(server: &str) -> ClientConfig {
    config(server)
        .with_user_agent(CLIENT_NAME)
        .unwrap()
        .with_first_cseq(CSeq::new(1).unwrap())
        .with_first_pipeline_id(PipelineId::new(PIPELINE).unwrap())
}

fn host(server: &str) -> Host {
    let mut host = Host::new(phony(server));
    host.connect(Security::Plain);
    host
}

fn ports(host: Option<[u8; 4]>, rtp: u16) -> AddressPair {
    let address = |port| match host {
        Some(host) => Address::new(AddressHost::V4(host.into()), port),
        None => Address::port_only(port),
    };
    AddressPair::new(address(rtp), address(rtp + 1))
}

fn all_formats() -> AcceptRanges {
    AcceptRanges::new([RangeFormat::Npt, RangeFormat::Smpte, RangeFormat::Clock]).unwrap()
}

fn udp(dest: AddressPair) -> SetupRequest {
    let spec = TransportSpec::unicast(RtpProfile::Avp, Some(dest));
    SetupRequest::new(TransportOffer::new([spec]).unwrap(), all_formats())
}

fn udp_or_tcp(dest: AddressPair) -> SetupRequest {
    let channels = InterleavedChannels::new(0, 1).unwrap();
    let specs = [
        TransportSpec::unicast(RtpProfile::Avp, Some(dest)),
        TransportSpec::interleaved(RtpProfile::Avp, channels),
    ];
    SetupRequest::new(TransportOffer::new(specs).unwrap(), all_formats())
}

fn basic(request: SetupRequest) -> SetupRequest {
    request.with_require(Require::new([FeatureTag::PlayBasic]).unwrap())
}

fn npt(millis: u64) -> NptTime {
    NptTime::at(Duration::from_millis(millis)).unwrap()
}

/// The answers read so far, and `what` of every report.
fn read(host: &mut Host) -> (Vec<(Method, Answer)>, Vec<(DamageKind, &'static str)>) {
    let mut answers = Vec::new();
    let mut reports = Vec::new();
    for event in host.events() {
        match event {
            Event::Response { method, answer, .. } => answers.push((method, *answer)),
            Event::Damage(damage) => reports.push((damage.kind(), damage.what())),
            Event::SessionEnded { .. } => {}
            other => panic!("{other:?}"),
        }
    }
    (answers, reports)
}

/// DESCRIBE, and the aggregate and stream URIs that follow from its answer.
fn describe(host: &mut Host, script: &mut Script, url: &str) -> (Url, Vec<Url>) {
    host.client
        .describe(&uri(url), DescribeRequest::new(), host.now)
        .unwrap();
    script.expect(&host.sent_one());
    script.answer(host);
    let (answers, reports) = read(host);
    // Content-Length says 271 and the RFC prints more: the rest is junk between two messages, which
    // the client tells of once the run has ended.
    assert_eq!(reports, []);
    let (_, answer) = &answers[0];
    assert_eq!(answer.body().len(), 271);
    let sdp = SdpDescription::parse(core::str::from_utf8(answer.body()).unwrap()).unwrap();
    let aggregate = sdp.get_first_attribute_value("control").flatten();
    let streams = ["trackID=1", "trackID=4"].map(|c| answer.control_uri(Some(c)).unwrap());
    assert_eq!(
        sdp.medias[0].attributes[0].value.as_deref().map(str::trim),
        Some("trackID=1")
    );
    (answer.control_uri(aggregate).unwrap(), streams.into())
}

const JUNK: (DamageKind, &str) = (DamageKind::Resynchronised, "RTSP junk");

fn skipped(what: &'static str) -> (DamageKind, &'static str) {
    (DamageKind::MetadataSkipped, what)
}

#[test]
fn a_1_media_on_demand() {
    let Some(mut script) = script("A.1") else {
        return;
    };
    let mut host = host("rtsp://example.com");
    let (aggregate, streams) = describe(&mut host, &mut script, "rtsp://example.com/twister.3gp");
    assert_eq!(aggregate.as_str(), "rtsp://example.com/twister.3gp/");

    let session = host.client.open(Startup::Sequential).unwrap();
    for (stream, port) in streams.iter().zip([8000, 8002]) {
        host.client
            .setup(session, stream, basic(udp(ports(None, port))), host.now)
            .unwrap();
        script.expect(&host.sent_one());
        script.answer(&mut host);
    }
    let (answers, reports) = read(&mut host);
    // The second answer ends its Transport with `;` and writes Accept-Range.
    assert_eq!(
        reports,
        [JUNK, skipped("Transport"), skipped("Accept-Ranges")]
    );
    let transport = answers[1].1.transport().unwrap();
    assert_eq!(transport.ssrc(), [0xA813_FC13]);
    assert_eq!(host.client.state(session), Some(SessionState::Ready));

    let play = PlayRequest::new()
        .with_range(TimeRange::Npt(Interval::From(npt(30_000))))
        .with_seek_style(SeekStyle::Rap);
    host.client
        .play(session, &aggregate, play, host.now)
        .unwrap();
    script.expect(&host.sent_one());
    script.answer(&mut host);
    assert_eq!(host.client.state(session), Some(SessionState::Play));
    let (answers, reports) = read(&mut host);
    // The SSRCs are not those of the SETUP answers, and no stream is dropped for it.
    assert_eq!(reports, []);
    let info = answers[0].1.rtp_info().unwrap();
    let first = info.streams()[0].resolve(answers[0].1.request_uri());
    assert_eq!(first.unwrap(), streams[1]);
    assert_eq!(host.client.streams(session), streams);

    host.client.pause(session, &aggregate, host.now).unwrap();
    script.expect(&host.sent_one());
    script.answer(&mut host);
    assert_eq!(host.client.state(session), Some(SessionState::Ready));
    let (answers, _) = read(&mut host);
    let remains = answers[0].1.range().unwrap().clone();

    let resume = PlayRequest::new()
        .with_range(remains)
        .with_seek_style(SeekStyle::Next);
    host.client
        .play(session, &aggregate, resume, host.now)
        .unwrap();
    script.expect(&host.sent_one());
    script.answer(&mut host);
    host.client.teardown(session, &aggregate, host.now).unwrap();
    script.expect(&host.sent_one());
    script.answer(&mut host);
    assert_eq!(read(&mut host).1, []);
    assert_eq!(host.client.state(session), None);
    assert!(script.messages.next().is_none());
}

#[test]
fn a_2_pipelining() {
    let Some(mut script) = script("A.2") else {
        return;
    };
    let mut host = host("rtsp://example.com");
    let (aggregate, streams) = describe(&mut host, &mut script, "rtsp://example.com/twister.3gp");

    let session = host.client.open(Startup::Pipelined).unwrap();
    for (stream, port) in streams.iter().zip([8000, 8002]) {
        host.client
            .setup(session, stream, basic(udp(ports(None, port))), host.now)
            .unwrap();
    }
    let play = PlayRequest::new()
        .with_range(TimeRange::Npt(Interval::From(npt(0))))
        .with_seek_style(SeekStyle::Rap);
    host.client
        .play(session, &aggregate, play, host.now)
        .unwrap();
    let sent = host.sent();
    assert_eq!(sent.len(), 3);
    sent.iter().for_each(|request| script.expect(request));

    for _ in 0..3 {
        script.answer(&mut host);
    }
    let (answers, reports) = read(&mut host);
    // The second Transport has an unclosed quote: its dest_addr is lost and the rest is kept.
    assert_eq!(
        reports,
        [JUNK, skipped("Transport"), skipped("Accept-Ranges")]
    );
    assert_eq!(answers[1].1.transport().unwrap().ssrc(), [0xA813_FC13]);
    assert_eq!(host.client.state(session), Some(SessionState::Play));
    assert_eq!(host.client.streams(session), streams);
    assert!(script.messages.next().is_none());
}

/// App. A.4 has two servers, hence two clients, and a TEARDOWN of a session with one stream.
#[test]
fn a_4_two_servers() {
    let Some(mut script) = script("A.4") else {
        return;
    };
    const AUDIO: &str = "rtsp://audio.example.com/twister/audio.en";
    const VIDEO: &str = "rtsp://video.example.com/twister/video";
    let mut set_up = |url: &str, dest| {
        let mut host = host(url);
        let session = host.client.open(Startup::Sequential).unwrap();
        host.client
            .setup(session, &uri(url), udp_or_tcp(dest), host.now)
            .unwrap();
        script.expect(&host.sent_one());
        script.answer(&mut host);
        assert_eq!(read(&mut host).1, []);
        (host, session)
    };
    let mut audio = set_up(AUDIO, ports(None, 3056));
    let mut video = set_up(VIDEO, ports(Some([192, 0, 2, 53]), 3058));

    let ten_minutes = SmpteTime::new(0, 10, 0).unwrap();
    let range = SmpteRange::new(SmpteRate::Unnamed, Interval::From(ten_minutes)).unwrap();
    let play = PlayRequest::new().with_range(TimeRange::Smpte(range));
    for ((host, session), url) in [(&mut video, VIDEO), (&mut audio, AUDIO)] {
        host.client
            .play(*session, &uri(url), play.clone(), host.now)
            .unwrap();
        script.expect(&host.sent_one());
        script.answer(host);
        // `seq` has more than five digits.
        assert_eq!(read(host).1, [skipped("RTP-Info")]);
        assert_eq!(host.client.state(*session), Some(SessionState::Play));
    }
    for ((host, session), url) in [(&mut audio, AUDIO), (&mut video, VIDEO)] {
        host.client.teardown(*session, &uri(url), host.now).unwrap();
        script.expect(&host.sent_one());
        script.answer(host);
        assert_eq!(read(host).1, []);
        assert_eq!(host.client.state(*session), None);
    }
    assert!(script.messages.next().is_none());
}

/// App. A.5: one stream, played by the aggregate URI, and then by the URI of the stream.
#[test]
fn a_5_single_stream() {
    const FILE: &str = "rtsp://foo.example.com/test.wav";
    let play_by = |aggregate: bool| {
        let mut script = script("A.5")?;
        let mut host = host(FILE);
        let request = DescribeRequest::new()
            .with_accept("application/x-rtsp-mh, application/sdp")
            .unwrap();
        host.client.describe(&uri(FILE), request, host.now).unwrap();
        script.expect(&host.sent_one());
        script.answer(&mut host);
        let (answers, reports) = read(&mut host);
        assert_eq!(reports, []);
        let description = &answers[0].1;
        assert_eq!(
            description.content_type().map(str::trim),
            Some("application/sdp")
        );
        let stream = description.control_uri(Some("streamid=0")).unwrap();

        let session = host.client.open(Startup::Sequential).unwrap();
        host.client
            .setup(session, &stream, udp(ports(None, 6970)), host.now)
            .unwrap();
        script.expect(&host.sent_one());
        script.answer(&mut host);
        assert_eq!(read(&mut host).1, []);
        let target = if aggregate {
            description.control_uri(Some("*")).unwrap()
        } else {
            stream
        };
        host.client
            .play(session, &target, PlayRequest::new(), host.now)
            .unwrap();
        Some((script, host, session, host_play_wanted(aggregate)))
    };
    for aggregate in [true, false] {
        let Some((mut script, mut host, session, wanted_uri)) = play_by(aggregate) else {
            return;
        };
        let sent = host.sent_one();
        assert_eq!(sent.uri, wanted_uri);
        if aggregate {
            script.expect(&sent);
        } else {
            script.next();
        }
        script.answer(&mut host);
        assert_eq!(read(&mut host).1, [skipped("RTP-Info")]);
        assert_eq!(host.client.state(session), Some(SessionState::Play));
        if !aggregate {
            // The RFC prints the host of this request as example.com, where every other message of
            // the section has foo.example.com. A client for one server cannot send that.
            let printed = script.next();
            assert_eq!(
                printed.start_line,
                "PLAY rtsp://example.com/test.wav/streamid=0 RTSP/2.0"
            );
            let printed = Message {
                start_line: printed.start_line.replace("//example", "//foo.example"),
                ..printed
            };
            let mut only = Script {
                messages: vec![printed].into_iter(),
            };
            only.expect(&sent);
        }
    }
}

fn host_play_wanted(aggregate: bool) -> &'static str {
    if aggregate {
        "rtsp://foo.example.com/test.wav/"
    } else {
        "rtsp://foo.example.com/test.wav/streamid=0"
    }
}
