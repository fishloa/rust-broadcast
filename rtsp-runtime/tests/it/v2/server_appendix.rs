//! The server side of RFC 7826 App. A.1 to A.6: fed the client's messages as the RFC prints them, the
//! engine answers what the server of the RFC answers.
//!
//! The host's part of an answer (the description, the media, the server's own addresses) is read from
//! the RFC's answer and goes through the typed answers. Everything is compared by parsed value: the
//! status, and every header but `Expires` and `Cache-Control`, which belong to caching (§16, not
//! implemented). What the RFC has wrong in its answers is put right here, and named.

use broadcast_core::Profile;
use rtsp_runtime::v2::{
    AcceptRanges, AnswerError, CSeq, Date, DescribeAnswer, FeatureTag, HeaderLimits, HeaderName,
    Interval, MediaExtent, MediaProperties, MediaRange, PauseAnswer, PlayAnswer, Reading,
    RedirectAnswer, Redirection, RtpInfo, Security, SeekStyle, ServerAnswer, ServerEvent,
    SetupAnswer, Supported, TimeRange, TransportAnswer, UtcTime,
};
use url::Url;

use super::appendix::{Message, appendix_a};
use super::bench::{Bench, Got, config, from_npt, ticket, uri};
use super::client_appendix::wire;

const CLIENT: &str = "192.0.2.53:41000";

pub fn limits() -> HeaderLimits {
    HeaderLimits::for_profile(Profile::Device)
}

macro_rules! typed {
    ($ty:ty, $value:expr) => {
        <$ty>::parse(
            $value,
            &$crate::v2::server_appendix::limits(),
            Reading::BestEffort,
        )
        .unwrap()
        .into_parts()
        .0
    };
}
pub(super) use typed;

/// A header value as the typed value it stands for.
pub fn meaning(name: &str, value: &str) -> String {
    macro_rules! print {
        ($ty:ty) => {
            format!("{:?}", typed!($ty, value))
        };
    }
    match name.to_ascii_lowercase().as_str() {
        "cseq" => print!(CSeq),
        "date" => print!(Date),
        "transport" => print!(TransportAnswer),
        "accept-ranges" => print!(AcceptRanges),
        "media-properties" => print!(MediaProperties),
        "range" => print!(TimeRange),
        "seek-style" => print!(SeekStyle),
        "rtp-info" => print!(RtpInfo),
        "supported" => print!(Supported),
        "session" => print!(rtsp_runtime::v2::Session),
        "notify-reason" => print!(rtsp_runtime::v2::NotifyReason),
        "request-status" => print!(rtsp_runtime::v2::RequestStatus),
        "media-range" => print!(MediaRange),
        "scale" => print!(rtsp_runtime::v2::Scale),
        "terminate-reason" => print!(rtsp_runtime::v2::TerminateReason),
        "pipelined-requests" => value.trim().parse::<u64>().unwrap().to_string(),
        "server" | "content-type" | "content-base" | "location" => value.trim().to_owned(),
        other => panic!("no meaning for {other}"),
    }
}

/// One conversation: the messages of a section between the client and one server.
struct Play {
    bench: Bench,
    messages: std::vec::IntoIter<Message>,
    /// The identifier the RFC has, and ours for it.
    ids: Option<(String, String)>,
    aggregate: Option<Url>,
}

fn conversation(section: &str, server: &str) -> Option<Play> {
    let mut messages = appendix_a("rtsp-runtime v2 server")?;
    messages.retain(|message| message.section == section);
    // The SETUPs of A.1 to A.3 require `play.basic`.
    let mut bench = Bench::new(config().with_server_header(server).unwrap());
    let security = if section == "A.3" {
        Security::Tls
    } else {
        Security::Plain
    };
    bench.accept_from(1, CLIENT, security);
    Some(Play {
        bench,
        messages: messages.into_iter(),
        ids: None,
        aggregate: None,
    })
}

/// The answer of the RFC with its mistakes put right.
fn corrected(mut message: Message) -> Message {
    for (name, value) in &mut message.headers {
        // A.1, A.2 and A.3 write `Accept-Range: NPT`.
        if name == "Accept-Range" {
            *name = "Accept-Ranges".to_owned();
        }
        // The second SETUP answers of A.2 and A.3 leave a quote open.
        if name == "Transport" {
            *value = value.replace("192.0.2.53:8003;", "192.0.2.53:8003\";");
        }
    }
    message
}

impl Play {
    fn next(&mut self) -> Message {
        self.messages.next().expect("another message")
    }

    fn feed(&mut self, request: &Message) {
        assert!(
            request.start_line.ends_with("RTSP/2.0"),
            "{}",
            request.start_line
        );
        let mut bytes = String::from_utf8(wire(request)).unwrap();
        if let Some((theirs, ours)) = &self.ids {
            bytes = bytes.replace(theirs, ours);
        }
        self.bench.feed(1, bytes.as_bytes());
    }

    /// Answers the question the server has with the host's part of `message`.
    fn host(&mut self, message: &Message) {
        let events = self.bench.events();
        let [event] = &events[..] else {
            panic!("{events:?}")
        };
        let answer = self.answer_of(event, message);
        let now = self.bench.now;
        self.bench
            .server
            .respond(ticket(event).unwrap(), answer, now)
            .unwrap();
    }

    fn answer_of(&self, event: &ServerEvent, message: &Message) -> ServerAnswer {
        let header = |name: &str| message.header(name).unwrap_or_else(|| panic!("{name}"));
        let extent = if message.section == "A.6" {
            MediaExtent::Now(live())
        } else {
            MediaExtent::Unchanged
        };
        match event {
            _ if message.start_line.contains(" 301 ") => {
                let location = uri(header("Location").trim());
                RedirectAnswer::new(Redirection::MovedPermanently, location)
                    .unwrap()
                    .into()
            }
            ServerEvent::Describe { .. } => {
                let mut answer = DescribeAnswer::new(
                    header("Content-Type").trim(),
                    message.body.join("\r\n").into_bytes(),
                )
                .unwrap();
                if let Some(base) = message.header("Content-Base") {
                    answer = answer.with_content_base(uri(base.trim()));
                }
                answer.into()
            }
            ServerEvent::Setup { .. } => {
                let transport = typed!(TransportAnswer, header("Transport")).spec().clone();
                let formats = typed!(AcceptRanges, header("Accept-Ranges"));
                let properties = typed!(MediaProperties, header("Media-Properties"));
                if message.section == "A.6" {
                    // The RFC's own example has no Media-Range, which §13.3 makes mandatory here.
                    let without = SetupAnswer::new(
                        transport.clone(),
                        formats.clone(),
                        properties.clone(),
                        MediaExtent::Unchanged,
                    );
                    let missing = AnswerError::Missing(HeaderName::MediaRange);
                    assert_eq!(without.unwrap_err(), missing);
                }
                let mut answer = SetupAnswer::new(transport, formats, properties, extent).unwrap();
                if let Some(aggregate) = &self.aggregate {
                    answer = answer.with_aggregate(aggregate.clone());
                }
                answer.into()
            }
            ServerEvent::Play { .. } => {
                let range = typed!(TimeRange, header("Range"));
                let style = typed!(SeekStyle, header("Seek-Style"));
                PlayAnswer::new(range, style, extent)
                    .unwrap()
                    .with_rtp_info(typed!(RtpInfo, header("RTP-Info")))
                    .into()
            }
            ServerEvent::Pause { .. } => {
                PauseAnswer::new(typed!(TimeRange, header("Range")), extent)
                    .unwrap()
                    .into()
            }
            other => panic!("{other:?}"),
        }
    }

    fn compare(&mut self, got: &Got, want: &Message) {
        let line = &want.start_line;
        let status = line.split(' ').nth(1).unwrap();
        assert_eq!(got.status.to_string(), status, "{line}: {got:#?}");
        if let (Some(theirs), Some(ours), None) = (want.header("Session"), got.session(), &self.ids)
        {
            self.ids = Some((theirs.trim().to_owned(), ours.to_owned()));
        }
        let is_compared = |name: &str| {
            !["expires", "cache-control", "content-length"]
                .iter()
                .any(|other| other.eq_ignore_ascii_case(name))
        };
        let mut theirs: Vec<_> = want
            .headers
            .iter()
            .filter(|(name, _)| is_compared(name))
            .map(|(name, value)| (name.to_lowercase(), meaning(name, value)))
            .collect();
        let ids = self.ids.as_ref();
        let mut ours: Vec<_> = got
            .headers
            .iter()
            .filter(|(name, _)| is_compared(name))
            .filter(|(name, _)| want.section != "A.6" || !name.eq_ignore_ascii_case("Media-Range"))
            .map(|(name, value)| {
                let value = ids.map_or(value.clone(), |(theirs, ours)| value.replace(ours, theirs));
                (name.to_lowercase(), meaning(name, &value))
            })
            .collect();
        theirs.sort();
        ours.sort();
        assert_eq!(ours, theirs, "{line} CSeq {:?}", want.header("CSeq"));
        assert_eq!(got.body, want.body.join("\r\n").into_bytes(), "{line}");
    }

    /// The server's clock at the time the RFC prints.
    fn at_the_time_of(&mut self, answer: &Message) {
        let date = typed!(Date, answer.header("Date").unwrap());
        let now = self.bench.now;
        self.bench
            .server
            .set_wall_clock(date.timestamp().unwrap(), now);
    }

    /// `count` requests in a row, then their answers.
    fn exchange(&mut self, count: usize, asks_host: bool) -> Vec<Got> {
        let requests: Vec<_> = (0..count).map(|_| self.next()).collect();
        let answers: Vec<_> = (0..count).map(|_| corrected(self.next())).collect();
        self.at_the_time_of(&answers[0]);
        for request in &requests {
            self.feed(request);
        }
        if asks_host {
            for answer in &answers {
                self.host(answer);
            }
        }
        let got = self.bench.responses(1);
        assert_eq!(got.len(), count);
        for (got, want) in got.iter().zip(&answers) {
            self.compare(got, want);
        }
        got
    }

    fn end(mut self) {
        assert!(self.messages.next().is_none());
        assert_eq!(self.bench.server.sessions().count(), 0);
    }
}

fn live() -> MediaRange {
    let clock = UtcTime::new("2013-01-23T15:15:56Z".parse().unwrap()).unwrap();
    MediaRange::new([from_npt(0), TimeRange::Clock(Interval::From(clock))])
}

const PHONY: &str = "PhonyServer/1.0";

#[test]
fn a_1_media_on_demand() {
    let Some(mut play) = conversation("A.1", PHONY) else {
        return;
    };
    play.aggregate = Some(uri("rtsp://example.com/twister.3gp/"));
    play.exchange(1, true);
    play.exchange(1, true);
    play.exchange(1, true);
    play.exchange(1, true);
    play.exchange(1, true);
    play.exchange(1, true);
    // TEARDOWN is the engine's own.
    play.exchange(1, false);
    play.end();
}

#[test]
fn a_2_pipelining() {
    let Some(mut play) = conversation("A.2", PHONY) else {
        return;
    };
    play.aggregate = Some(uri("rtsp://example.com/twister.3gp/"));
    play.exchange(1, true);
    // The three requests arrive before the session has an identifier.
    play.exchange(3, true);
    assert!(play.messages.next().is_none());
    assert_eq!(play.bench.server.sessions().count(), 1);
}

/// App. A.3 is about SRTP, which is not implemented: the redirection to TLS and the description are
/// the RFC's, and the transports are refused.
#[test]
fn a_3_secured_media() {
    let Some(mut play) = conversation("A.3", PHONY) else {
        return;
    };
    play.exchange(1, true);
    play.exchange(1, true);
    for _ in 0..3 {
        let request = play.next();
        play.feed(&request);
    }
    let got = play.bench.responses(1);
    let status: Vec<_> = got.iter().map(|got| got.status).collect();
    assert_eq!(status, [461, 461, 454]);
    // §18.54: "no transport header is returned".
    assert!(got.iter().all(|got| got.header("Transport").is_none()));
}

#[test]
fn a_4_two_servers() {
    for (host, server) in [("audio", "PhonyServer/1.0"), ("video", "PhonyServer/2.0")] {
        let Some(mut play) = conversation("A.4", server) else {
            return;
        };
        let all: Vec<_> = play.messages.by_ref().collect();
        let mut mine = Vec::new();
        for pair in all.chunks(2) {
            if pair[0].start_line.contains(host) {
                mine.extend_from_slice(pair);
            }
        }
        // The video server calls itself PhonyServer/1.0 in its first answer only.
        for message in &mut mine {
            for (name, value) in &mut message.headers {
                if name == "Server" {
                    *value = server.to_owned();
                }
            }
        }
        play.messages = mine.into_iter();
        play.exchange(1, true);
        play.exchange(1, true);
        play.exchange(1, false);
        play.end();
    }
}

/// App. A.5: "it is also required that servers accept" the URI of the only stream.
#[test]
fn a_5_single_stream() {
    let Some(mut play) = conversation("A.5", PHONY) else {
        return;
    };
    play.aggregate = Some(uri("rtsp://foo.example.com/test.wav/"));
    play.exchange(1, true);
    play.exchange(1, true);
    play.exchange(1, true);
    let mut last = play.next();
    // The RFC prints example.com here, where all of the section has foo.example.com.
    last.start_line = last
        .start_line
        .replace("//example.com", "//foo.example.com");
    play.feed(&last);
    play.bench.serve();
    let got = &play.bench.responses(1)[0];
    assert_eq!((got.status, got.cseq()), (200, 3));
}

#[test]
fn a_6_multicast() {
    let Some(mut play) = conversation("A.6", PHONY) else {
        return;
    };
    let got = play.exchange(1, true);
    assert_eq!(got[0].header("Supported"), Some("play.basic"));
    let got = play.exchange(1, true);
    assert!(got[0].header("Media-Range").is_some());
    play.exchange(1, true);
    assert!(play.messages.next().is_none());
}

/// §11.1: the feature is there whatever the host names besides, and only what is missing is told.
#[test]
fn play_basic_is_always_there() {
    let scale = || Supported::new([FeatureTag::PlayScale]).unwrap();
    let both = || Supported::new([FeatureTag::PlayScale, FeatureTag::PlayBasic]).unwrap();
    for (config, supported) in [
        (config(), "play.basic"),
        (config().with_supported(scale()), "play.basic, play.scale"),
        (config().with_supported(both()), "play.scale, play.basic"),
    ] {
        let mut bench = Bench::new(config);
        bench.accept(1);
        let setup = |required: &str| {
            format!(
                "SETUP rtsp://example.com/movie/track0 RTSP/2.0\nCSeq: 2\nRequire: {required}\n\
                 Transport: RTP/AVP/TCP;unicast;interleaved=0-1\nAccept-Ranges: npt\nSupported: a.b",
            )
        };
        let got = bench.ask(1, &setup("play.basic, x.y"));
        assert_eq!(got.status, 551);
        assert_eq!(got.header("Unsupported"), Some("x.y"));
        assert_eq!(got.header("Supported"), Some(supported));
        assert_eq!(bench.server.sessions().count(), 0);
        assert_eq!(bench.ask(1, &setup("play.basic")).status, 200);
    }
}
