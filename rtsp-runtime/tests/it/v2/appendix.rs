//! Every typed header of the 61 RTSP messages in RFC 7826 App. A, against values written by hand.
//!
//! The messages are read from the private transcription when the test runs, with their continuation
//! lines still folded. An expected value is compared in full, and a header without one, or an
//! expected value without its header, fails. The errors the RFC has in its examples are pinned with
//! what each reading mode makes of them.

use core::time::Duration;

use rtsp_runtime::v2::{
    AcceptRanges, Address, AddressPair, CSeq, ContentModification, Date, Decimal, FeatureTag,
    HeaderFault, HeaderName, Host, InterleavedChannels, Interval, MediaProperties, NptTime,
    OfferEntry, PipelineId, RandomAccess, RangeFormat, Reading, Require, Retention, RtpInfo,
    RtpProfile, SeekStyle, Session, SessionToken, SmpteRange, SmpteRate, SmpteTime, SsrcInfo,
    StreamInfo, Supported, TimeRange, TransportAnswer, TransportOffer, TransportSpec,
};
use url::Url;

use super::typed::{Side, Typed, read};

const APPENDICES: &str = "rtp/rtsp2/rfc7826-23-references-and-appendices.md";

#[derive(Clone)]
pub struct Message {
    pub section: String,
    pub start_line: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<String>,
}

impl Message {
    fn side(&self) -> Side {
        if self.start_line.starts_with("RTSP/") {
            Side::Response
        } else {
            Side::Request
        }
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// `A.1 C2` for the request with CSeq 2 of App. A.1, `A.1 S2` for its answer.
    fn id(&self) -> String {
        let role = match self.side() {
            Side::Request => 'C',
            Side::Response => 'S',
        };
        let cseq = self.header("CSeq").expect("every message has a CSeq");
        format!("{} {role}{}", self.section, cseq.trim())
    }

    /// The message as it goes over the wire, folds included.
    pub fn wire(&self) -> Vec<u8> {
        let mut wire = format!("{}\r\n", self.start_line);
        for (name, value) in &self.headers {
            wire.push_str(&format!("{name}:{value}\r\n"));
        }
        wire.push_str("\r\n");
        wire.into_bytes()
    }

    fn body_len(&self) -> usize {
        self.body.iter().map(|line| line.len() + 2).sum()
    }
}

fn message_start(line: &str) -> Option<usize> {
    let text = line.trim_start();
    let (from, rest) = text.split_once("->")?;
    let (to, _) = rest.split_once(": ")?;
    let is_party = |p: &str| p.len() == 1 && p.chars().all(|c| c.is_ascii_uppercase());
    let start = rest.split_once(": ")?.1.trim_start();
    (is_party(from) && is_party(to)).then(|| line.len() - start.len())
}

pub fn appendix_a(who: &str) -> Option<Vec<Message>> {
    let text = test_fixtures::spec_string(APPENDICES, who)?;
    Some(messages(&text, "Appendix A.  ", "Appendix B.  "))
}

/// The messages printed from the line that starts with `from` to the one that starts with `to`.
pub fn messages(text: &str, from: &str, to: &str) -> Vec<Message> {
    let lines = text
        .lines()
        .skip_while(|line| !line.starts_with(from))
        .take_while(|line| !line.starts_with(to));
    let mut messages: Vec<Message> = Vec::new();
    let mut section = String::new();
    let mut column = None;
    for line in lines {
        if line.starts_with("A.") {
            section = line.split(".  ").next().unwrap().to_owned();
            column = None;
            continue;
        }
        if let Some(start) = message_start(line) {
            let is_rtsp = line.contains("RTSP/2.0");
            column = is_rtsp.then_some(start);
            if is_rtsp {
                messages.push(Message {
                    section: section.clone(),
                    start_line: line[start..].to_owned(),
                    headers: Vec::new(),
                    body: Vec::new(),
                });
            }
            continue;
        }
        let Some(start) = column else { continue };
        if line.trim().is_empty() {
            continue;
        }
        if line.len() - line.trim_start().len() < start {
            column = None;
            continue;
        }
        let message = messages.last_mut().unwrap();
        // One example of §13.5 has its headers a column further right than its start line.
        let start = if message.headers.is_empty() {
            line.len() - line.trim_start().len()
        } else {
            start
        };
        column = Some(start);
        let line = &line[start..];
        if !message.body.is_empty() || line.starts_with("v=") {
            message.body.push(line.to_owned());
        } else if line.starts_with(' ') {
            let value = &mut message.headers.last_mut().unwrap().1;
            value.push_str("\r\n");
            value.push_str(line);
        } else {
            let (name, value) = line.split_once(':').expect("a header line");
            message.headers.push((name.to_owned(), value.to_owned()));
        }
    }
    messages
}

/// What one header must give.
struct Want {
    header: HeaderName,
    outcome: Outcome,
}

enum Outcome {
    Value(Typed),
    /// Best effort gives the value and these reports, strict the first of them as the error.
    Repaired(Typed, Vec<HeaderFault>),
    /// An offer of one specification that is legal and not implemented, in both modes.
    IgnoredOffer(HeaderFault),
    /// Best effort and strict each fail.
    Refused {
        best_effort: HeaderFault,
        strict: HeaderFault,
    },
}

fn is(value: impl Into<Typed>) -> Want {
    let value = value.into();
    Want {
        header: value.header(),
        outcome: Outcome::Value(value),
    }
}

fn repaired(value: impl Into<Typed>, reports: &[HeaderFault]) -> Want {
    let value = value.into();
    Want {
        header: value.header(),
        outcome: Outcome::Repaired(value, reports.to_vec()),
    }
}

fn cseq(n: u32) -> Want {
    is(CSeq::new(n).unwrap())
}

fn date(rfc3339: &str) -> Want {
    is(Date::new(rfc3339.parse().unwrap()).unwrap())
}

const FIRST: &str = "OccldOFFq23KwjYpAnBbUr";
const VIDEO: &str = "P5it3pMo6xHkjUcDrNkBjf";
const WAVE: &str = "NYkqQYKk0bb12BY3goyoyO";
const LIVE: &str = "qHj4jidpmF6zy9v9tNbtxr";

fn session(id: &str) -> Want {
    is(Session::new(SessionToken::try_from(id).unwrap()))
}

fn pipelined() -> Want {
    is(PipelineId::new(7654).unwrap())
}

fn require(tag: FeatureTag) -> Want {
    is(Require::new([tag]).unwrap())
}

fn supported(tags: &[FeatureTag]) -> Want {
    is(Supported::new(tags.to_vec()).unwrap())
}

fn formats(formats: &[RangeFormat]) -> Want {
    is(AcceptRanges::new(formats.to_vec()).unwrap())
}

fn three_formats() -> Want {
    formats(&[RangeFormat::Npt, RangeFormat::Smpte, RangeFormat::Clock])
}

fn on_demand(random_access_millis: u32) -> Want {
    let distance = Decimal::new(
        u64::from(random_access_millis / 1000),
        random_access_millis % 1000 * 1_000_000,
    );
    is(MediaProperties::new(
        RandomAccess::Anywhere(Some(distance.unwrap())),
        ContentModification::Immutable,
        Retention::Unlimited,
    ))
}

fn npt(millis: u64) -> NptTime {
    NptTime::at(Duration::from_millis(millis)).unwrap()
}

fn npt_from(millis: u64) -> Want {
    is(TimeRange::Npt(Interval::From(npt(millis))))
}

fn npt_between(start: u64, end: u64) -> Want {
    is(TimeRange::Npt(Interval::Between(npt(start), npt(end))))
}

fn smpte(interval: Interval<SmpteTime>) -> Want {
    is(TimeRange::Smpte(
        SmpteRange::new(SmpteRate::Unnamed, interval).unwrap(),
    ))
}

fn ports(host: Option<[u8; 4]>, rtp: u16) -> AddressPair {
    let address = |port| match host {
        Some(host) => Address::new(Host::V4(host.into()), port),
        None => Address::port_only(port),
    };
    AddressPair::new(address(rtp), address(rtp + 1))
}

const CLIENT: Option<[u8; 4]> = Some([192, 0, 2, 53]);
const SERVER: Option<[u8; 4]> = Some([198, 51, 100, 5]);
const GROUP: Option<[u8; 4]> = Some([233, 252, 0, 54]);

fn udp(dest: AddressPair) -> TransportSpec {
    TransportSpec::unicast(RtpProfile::Avp, Some(dest))
}

fn offer(specs: &[TransportSpec]) -> Want {
    is(TransportOffer::new(specs.to_vec()).unwrap())
}

fn offer_with_tcp(dest: AddressPair) -> Want {
    let channels = InterleavedChannels::new(0, 1).unwrap();
    offer(&[
        udp(dest),
        TransportSpec::interleaved(RtpProfile::Avp, channels),
    ])
}

fn answer(client_port: u16, server_port: u16, ssrc: &[u32]) -> TransportAnswer {
    TransportAnswer::new(
        udp(ports(CLIENT, client_port))
            .with_src(ports(SERVER, server_port))
            .unwrap()
            .with_ssrc(ssrc.to_vec()),
    )
}

fn stream(url: &str, ssrc: SsrcInfo) -> StreamInfo {
    StreamInfo::new(&Url::parse(url).unwrap(), ssrc).unwrap()
}

fn two_streams(scheme: &str, video: (u16, u32), audio: (u16, u32)) -> RtpInfo {
    let url = |track| format!("{scheme}://example.com/twister.3gp/trackID={track}");
    RtpInfo::new([
        stream(&url(4), SsrcInfo::new(0x0D12_F123, video.0, video.1)),
        stream(&url(1), SsrcInfo::new(0x4F31_2DD8, audio.0, audio.1)),
    ])
}

fn first_range(scheme: &str) -> RtpInfo {
    two_streams(scheme, (12345, 3_450_012), (54321, 2_876_889))
}

fn without_seq(url: &str, ssrc: u32, rtptime: u32) -> Want {
    let info = RtpInfo::new([stream(url, SsrcInfo::from_rtptime(ssrc, rtptime))]);
    repaired(info, &[HeaderFault::Syntax("seq")])
}

fn style(style: SeekStyle) -> Want {
    is(style)
}

fn srtp_offer() -> Want {
    Want {
        header: HeaderName::Transport,
        outcome: Outcome::IgnoredOffer(SRTP),
    }
}

const SRTP: HeaderFault = HeaderFault::NotUnderstood("RTP profile");

/// The typed headers of each message, in the order they are written. `Accept-Range`, which three
/// answers have for `Accept-Ranges`, is some other header, so those three have none.
fn expected() -> Vec<(&'static str, Vec<Want>)> {
    use FeatureTag::{PlayBasic, PlayScale};
    use RangeFormat::{Clock, Npt, Smpte};
    let ten_minutes = SmpteTime::new(0, 10, 0).unwrap();
    let smpte_end = SmpteTime::new(1, 49, 23).unwrap();
    let multicast = || {
        TransportSpec::multicast(RtpProfile::Avp, Some(ports(GROUP, 3456)))
            .with_ttl(16)
            .unwrap()
    };
    vec![
        ("A.1 C1", vec![cseq(1)]),
        ("A.1 S1", vec![cseq(1), date("2013-12-20T10:20:32Z")]),
        (
            "A.1 C2",
            vec![
                cseq(2),
                require(PlayBasic),
                offer(&[udp(ports(None, 8000))]),
                three_formats(),
            ],
        ),
        (
            "A.1 S2",
            vec![
                cseq(2),
                is(answer(8000, 9000, &[0x93CB_001E])),
                session(FIRST),
                date("2013-12-20T10:20:33Z"),
                formats(&[Npt]),
                on_demand(20),
            ],
        ),
        (
            "A.1 C3",
            vec![
                cseq(3),
                require(PlayBasic),
                offer(&[udp(ports(None, 8002))]),
                session(FIRST),
                three_formats(),
            ],
        ),
        (
            "A.1 S3",
            vec![
                cseq(3),
                repaired(
                    answer(8002, 9002, &[0xA813_FC13]),
                    &[HeaderFault::EmptyElement],
                ),
                session(FIRST),
                date("2013-12-20T10:20:33Z"),
                on_demand(800),
            ],
        ),
        (
            "A.1 C4",
            vec![
                cseq(4),
                npt_from(30_000),
                style(SeekStyle::Rap),
                session(FIRST),
            ],
        ),
        (
            "A.1 S4",
            vec![
                cseq(4),
                date("2013-12-20T10:20:34Z"),
                session(FIRST),
                npt_between(30_000, 634_100),
                style(SeekStyle::Rap),
                is(first_range("rtsp")),
            ],
        ),
        ("A.1 C5", vec![cseq(5), session(FIRST)]),
        (
            "A.1 S5",
            vec![
                cseq(5),
                date("2013-12-20T10:20:35Z"),
                session(FIRST),
                npt_between(30_870, 634_100),
            ],
        ),
        (
            "A.1 C6",
            vec![
                cseq(6),
                npt_between(30_870, 634_100),
                style(SeekStyle::Next),
                session(FIRST),
            ],
        ),
        (
            "A.1 S6",
            vec![
                cseq(6),
                date("2013-12-20T10:22:13Z"),
                session(FIRST),
                npt_between(30_870, 634_100),
                style(SeekStyle::Next),
                is(two_streams("rtsp", (12555, 6_330_012), (55021, 3_132_889))),
            ],
        ),
        ("A.1 C7", vec![cseq(7), session(FIRST)]),
        ("A.1 S7", vec![cseq(7), date("2013-12-20T10:31:53Z")]),
        ("A.2 C1", vec![cseq(1)]),
        ("A.2 S1", vec![cseq(1), date("2013-12-20T10:20:32Z")]),
        (
            "A.2 C2",
            vec![
                cseq(2),
                require(PlayBasic),
                offer(&[udp(ports(None, 8000))]),
                three_formats(),
                pipelined(),
            ],
        ),
        (
            "A.2 C3",
            vec![
                cseq(3),
                require(PlayBasic),
                offer(&[udp(ports(None, 8002))]),
                three_formats(),
                pipelined(),
            ],
        ),
        (
            "A.2 C4",
            vec![cseq(4), npt_from(0), style(SeekStyle::Rap), pipelined()],
        ),
        (
            "A.2 S2",
            vec![
                cseq(2),
                is(answer(8000, 9000, &[0x93CB_001E])),
                session(FIRST),
                date("2013-12-20T10:20:32Z"),
                formats(&[Npt]),
                pipelined(),
                on_demand(200),
            ],
        ),
        (
            "A.2 S3",
            vec![
                cseq(3),
                repaired(
                    TransportAnswer::new(
                        TransportSpec::unicast(RtpProfile::Avp, None)
                            .with_src(ports(SERVER, 9002))
                            .unwrap()
                            .with_ssrc([0xA813_FC13]),
                    ),
                    &[HeaderFault::UnterminatedQuote],
                ),
                session(FIRST),
                date("2013-12-20T10:20:32Z"),
                pipelined(),
                on_demand(800),
            ],
        ),
        (
            "A.2 S4",
            vec![
                cseq(4),
                date("2013-12-20T10:20:32Z"),
                session(FIRST),
                npt_between(0, 623_100),
                style(SeekStyle::Rap),
                is(first_range("rtsp")),
                pipelined(),
            ],
        ),
        ("A.3 C1", vec![cseq(1)]),
        ("A.3 S1", vec![cseq(1), date("2013-12-20T10:25:32Z")]),
        ("A.3 C2", vec![cseq(2)]),
        ("A.3 S2", vec![cseq(2), date("2013-12-20T10:25:33Z")]),
        (
            "A.3 C3",
            vec![
                cseq(3),
                require(PlayBasic),
                srtp_offer(),
                three_formats(),
                pipelined(),
            ],
        ),
        (
            "A.3 C4",
            vec![
                cseq(4),
                require(PlayBasic),
                srtp_offer(),
                three_formats(),
                pipelined(),
            ],
        ),
        (
            "A.3 C5",
            vec![cseq(5), npt_from(0), style(SeekStyle::Rap), pipelined()],
        ),
        (
            "A.3 S3",
            vec![
                cseq(3),
                Want {
                    header: HeaderName::Transport,
                    outcome: Outcome::Refused {
                        best_effort: SRTP,
                        strict: SRTP,
                    },
                },
                session(FIRST),
                date("2013-12-20T10:25:34Z"),
                formats(&[Npt]),
                pipelined(),
                on_demand(200),
            ],
        ),
        (
            "A.3 S4",
            vec![
                cseq(4),
                Want {
                    header: HeaderName::Transport,
                    outcome: Outcome::Refused {
                        best_effort: SRTP,
                        strict: HeaderFault::UnterminatedQuote,
                    },
                },
                session(FIRST),
                date("2013-12-20T10:25:34Z"),
                pipelined(),
                on_demand(800),
            ],
        ),
        (
            "A.3 S5",
            vec![
                cseq(5),
                date("2013-12-20T10:25:34Z"),
                session(FIRST),
                npt_between(0, 623_100),
                style(SeekStyle::Rap),
                repaired(first_range("rtsps"), &[HeaderFault::EmptyElement]),
                pipelined(),
            ],
        ),
        (
            "A.4 C1",
            vec![cseq(1), offer_with_tcp(ports(None, 3056)), three_formats()],
        ),
        (
            "A.4 S1",
            vec![
                cseq(1),
                session(FIRST),
                is(answer(3056, 5000, &[])),
                date("2013-01-23T15:35:12Z"),
                formats(&[Npt, Smpte]),
                on_demand(20),
            ],
        ),
        (
            "A.4 C1",
            vec![
                cseq(1),
                offer_with_tcp(ports(CLIENT, 3058)),
                three_formats(),
            ],
        ),
        (
            "A.4 S1",
            vec![
                cseq(1),
                session(VIDEO),
                is(answer(3058, 5002, &[])),
                date("2013-01-23T15:35:12Z"),
                formats(&[Npt, Smpte]),
                on_demand(1200),
            ],
        ),
        (
            "A.4 C2",
            vec![cseq(2), session(VIDEO), smpte(Interval::From(ten_minutes))],
        ),
        (
            "A.4 S2",
            vec![
                cseq(2),
                session(VIDEO),
                smpte(Interval::Between(ten_minutes, smpte_end)),
                style(SeekStyle::FirstPrior),
                without_seq(
                    "rtsp://video.example.com/twister/video",
                    0xA17E_189D,
                    78_712_811,
                ),
                date("2013-01-23T15:35:13Z"),
            ],
        ),
        (
            "A.4 C2",
            vec![cseq(2), session(FIRST), smpte(Interval::From(ten_minutes))],
        ),
        (
            "A.4 S2",
            vec![
                cseq(2),
                session(FIRST),
                smpte(Interval::Between(ten_minutes, smpte_end)),
                style(SeekStyle::FirstPrior),
                without_seq(
                    "rtsp://audio.example.com/twister/audio.en",
                    0x3D12_4F01,
                    1_032_181,
                ),
                date("2013-01-23T15:35:13Z"),
            ],
        ),
        ("A.4 C3", vec![cseq(3), session(FIRST)]),
        ("A.4 S3", vec![cseq(3), date("2013-01-23T15:36:52Z")]),
        ("A.4 C3", vec![cseq(3), session(VIDEO)]),
        ("A.4 S3", vec![cseq(3), date("2013-01-23T15:36:52Z")]),
        ("A.5 C1", vec![cseq(1)]),
        ("A.5 S1", vec![cseq(1), date("2013-01-23T15:36:52Z")]),
        (
            "A.5 C2",
            vec![offer(&[udp(ports(None, 6970))]), cseq(2), three_formats()],
        ),
        (
            "A.5 S2",
            vec![
                is(answer(6970, 6970, &[0xEAB9_8712])),
                cseq(2),
                session(WAVE),
                date("2013-01-23T15:36:52Z"),
                formats(&[Npt]),
                on_demand(500),
            ],
        ),
        ("A.5 C3", vec![cseq(3), session(WAVE)]),
        (
            "A.5 S3",
            vec![
                cseq(3),
                date("2013-01-23T15:36:52Z"),
                session(WAVE),
                npt_between(0, 600_000),
                style(SeekStyle::Rap),
                without_seq(
                    "rtsp://foo.example.com/test.wav/streamid=0",
                    0x0D12_F123,
                    3_781_123,
                ),
            ],
        ),
        ("A.5 C3", vec![cseq(3), session(WAVE)]),
        ("A.6 C1", vec![cseq(1), supported(&[PlayBasic, PlayScale])]),
        (
            "A.6 S1",
            vec![
                cseq(1),
                date("2013-01-23T15:36:52Z"),
                supported(&[PlayBasic]),
            ],
        ),
        (
            "A.6 C2",
            vec![cseq(2), offer(&[multicast()]), three_formats()],
        ),
        (
            "A.6 S2",
            vec![
                cseq(2),
                date("2013-01-23T15:36:52Z"),
                is(TransportAnswer::new(
                    multicast().with_ssrc([0x4D12_AB92, 0x0DF8_76A3]),
                )),
                session(LIVE),
                formats(&[Npt, Clock]),
                is(MediaProperties::new(
                    RandomAccess::NoSeeking,
                    ContentModification::TimeProgressing,
                    Retention::TimeDuration(Decimal::ZERO),
                )),
            ],
        ),
        ("A.6 C3", vec![cseq(3), session(LIVE)]),
        (
            "A.6 S3",
            vec![
                cseq(3),
                date("2013-01-23T15:36:52Z"),
                session(LIVE),
                style(SeekStyle::Next),
                npt_from(1_256_000),
                is(RtpInfo::new([stream(
                    "rtsp://live.example.com/concert/audio",
                    SsrcInfo::new(0x0D12_F123, 1473, 80_000),
                )])),
            ],
        ),
        ("A.7 C1", vec![cseq(1), supported(&[PlayBasic, PlayScale])]),
        (
            "A.7 S1",
            vec![
                cseq(1),
                supported(&[
                    PlayBasic,
                    PlayScale,
                    FeatureTag::try_from("com.example.flight").unwrap(),
                ]),
            ],
        ),
        (
            "A.7 C3",
            vec![
                cseq(3),
                offer_with_tcp(ports(CLIENT, 3056)),
                require(PlayScale),
                three_formats(),
            ],
        ),
        (
            "A.7 S3",
            vec![
                cseq(3),
                session(FIRST),
                is(answer(3056, 5000, &[])),
                formats(&[Npt, Smpte]),
                on_demand(800),
            ],
        ),
    ]
}

fn check(id: &str, want: &Want, side: Side, value: &str) {
    let at = format!("{id} {}", want.header);
    let best = read(want.header, side, value, Reading::BestEffort);
    let strict = read(want.header, side, value, Reading::Strict);
    match &want.outcome {
        Outcome::Value(value) => {
            assert_eq!(best, Ok((value.clone(), vec![])), "{at}");
            assert_eq!(strict, Ok((value.clone(), vec![])), "{at}, strict");
        }
        Outcome::Repaired(value, reports) => {
            assert_eq!(best, Ok((value.clone(), reports.clone())), "{at}");
            assert_eq!(strict, Err(reports[0].clone()), "{at}, strict");
        }
        Outcome::IgnoredOffer(reason) => {
            for read in [best, strict] {
                let Ok((Typed::TransportOffer(offer), reports)) = read else {
                    panic!("{at}: {read:?}");
                };
                assert_eq!(reports, [], "{at}");
                let [OfferEntry::Ignored(ignored)] = offer.entries() else {
                    panic!("{at}: {offer:?}");
                };
                assert_eq!(ignored.reason(), reason, "{at}");
                assert_eq!(offer.understood().count(), 0, "{at}");
            }
        }
        Outcome::Refused {
            best_effort,
            strict: refused,
        } => {
            assert_eq!(best, Err(best_effort.clone()), "{at}");
            assert_eq!(strict, Err(refused.clone()), "{at}, strict");
        }
    }
}

#[test]
fn every_typed_header_has_its_hand_written_value() {
    let Some(messages) = appendix_a("every_typed_header_has_its_hand_written_value") else {
        return;
    };
    let expected = expected();
    assert_eq!(messages.len(), 61, "App. A has 61 RTSP messages");
    assert_eq!(expected.len(), messages.len());
    let mut checked = 0;
    for (message, (id, wants)) in messages.iter().zip(&expected) {
        assert_eq!(message.id(), *id);
        let typed: Vec<_> = message
            .headers
            .iter()
            .filter_map(|(name, value)| Some((HeaderName::from_wire(name)?, value)))
            .collect();
        let names: Vec<_> = typed.iter().map(|(name, _)| *name).collect();
        let wanted: Vec<_> = wants.iter().map(|want| want.header).collect();
        assert_eq!(names, wanted, "{id}: the typed headers of the message");
        for ((_, value), want) in typed.iter().zip(wants) {
            check(id, want, message.side(), value);
            checked += 1;
        }
    }
    assert_eq!(checked, 231, "typed headers in App. A");
}

#[test]
fn three_answers_misspell_accept_ranges_and_so_have_none() {
    let Some(messages) = appendix_a("three_answers_misspell_accept_ranges") else {
        return;
    };
    let misspelt: Vec<_> = messages
        .iter()
        .filter(|message| message.header("Accept-Range").is_some())
        .map(Message::id)
        .collect();
    assert_eq!(misspelt, ["A.1 S3", "A.2 S3", "A.3 S4"]);
    assert_eq!(HeaderName::from_wire("Accept-Range"), None);
    assert_eq!(
        HeaderName::from_wire("accept-RANGES"),
        Some(HeaderName::AcceptRanges)
    );
}

#[test]
fn content_length_is_short_in_four_describe_answers() {
    let Some(messages) = appendix_a("content_length_is_short_in_four_describe_answers") else {
        return;
    };
    let bodies: Vec<_> = messages
        .iter()
        .filter(|message| !message.body.is_empty())
        .map(|message| {
            let declared: usize = message
                .header("Content-Length")
                .unwrap()
                .trim()
                .parse()
                .unwrap();
            let mut wire = format!("{}\r\n", message.start_line);
            for (name, value) in &message.headers {
                wire.push_str(&format!("{name}:{value}\r\n"));
            }
            wire.push_str("\r\n");
            for line in &message.body {
                wire.push_str(&format!("{line}\r\n"));
            }
            let (parsed, consumed) =
                rtsp_types::Message::<Vec<u8>>::parse(wire.as_bytes()).unwrap();
            let rtsp_types::Message::Response(response) = parsed else {
                panic!("{}: a response", message.id());
            };
            assert_eq!(
                response.body().len(),
                declared,
                "the framer believes the header"
            );
            (
                message.id(),
                declared,
                message.body_len(),
                wire.len() - consumed,
            )
        })
        .collect();
    let row =
        |id: &str, declared, printed, left_over| (id.to_owned(), declared, printed, left_over);
    assert_eq!(
        bodies,
        [
            row("A.1 S1", 271, 283, 12),
            row("A.2 S1", 271, 280, 9),
            row("A.3 S2", 271, 282, 11),
            row("A.5 S1", 163, 163, 0),
            row("A.6 S1", 183, 188, 5),
        ]
    );
}

#[test]
fn time_progressing_answers_lack_the_media_range_the_rfc_demands() {
    let Some(messages) = appendix_a("time_progressing_answers_lack_the_media_range") else {
        return;
    };
    assert!(messages.iter().all(|m| m.header("Media-Range").is_none()));
    let limits = super::typed::limits();
    let progressing: Vec<_> = messages
        .iter()
        .filter_map(|m| Some((m.id(), m.header("Media-Properties")?)))
        .filter(|(_, value)| {
            let parsed = MediaProperties::parse(value, &limits, Reading::Strict).unwrap();
            parsed.value().is_time_progressing()
        })
        .map(|(id, _)| id)
        .collect();
    assert_eq!(
        progressing,
        ["A.6 S2"],
        "and the PLAY answer A.6 S3 of the same session"
    );
}

#[test]
fn rtp_info_names_other_ssrcs_than_the_setup_answers() {
    let Some(messages) = appendix_a("rtp_info_names_other_ssrcs_than_the_setup_answers") else {
        return;
    };
    let limits = super::typed::limits();
    let sections = ["A.1", "A.2", "A.3", "A.4", "A.5", "A.6"];
    let mismatched: Vec<_> = sections
        .into_iter()
        .filter(|section| {
            let of_section = || messages.iter().filter(|m| m.section == *section);
            let set_up: Vec<u32> = of_section()
                .filter(|m| m.side() == Side::Response)
                .filter_map(|m| m.header("Transport"))
                .filter_map(|v| v.split("ssrc=").nth(1))
                .flat_map(|v| v.split(['/', ';', '\r']).take(2))
                .filter_map(|ssrc| u32::from_str_radix(ssrc.trim(), 16).ok())
                .collect();
            let played: Vec<u32> = of_section()
                .filter_map(|m| m.header("RTP-Info"))
                .map(|v| RtpInfo::parse(v, &limits, Reading::BestEffort).unwrap())
                .flat_map(|parsed| {
                    let streams = parsed.value().streams().to_vec();
                    streams.into_iter().map(|s| s.ssrcs()[0].ssrc())
                })
                .collect();
            assert!(!played.is_empty());
            !set_up.is_empty() && played.iter().all(|ssrc| !set_up.contains(ssrc))
        })
        .collect();
    assert_eq!(
        mismatched,
        ["A.1", "A.2", "A.3", "A.5", "A.6"],
        "A.4 names none"
    );
}

/// The value of the first `header` line after `after` in a transcribed section, unfolded.
fn example(section: &str, after: &str, header: &str, who: &str) -> Option<String> {
    let text = test_fixtures::spec_string(&format!("rtp/rtsp2/{section}"), who)?;
    let text = &text[text.find(after).expect("the example is there")..];
    let start = text.find(header).expect("the header is there") + header.len();
    let mut lines = text[start..].lines();
    let mut value = lines.next().unwrap().trim().to_owned();
    for line in lines.take_while(|line| line.starts_with("             ")) {
        value.push(' ');
        value.push_str(line.trim());
    }
    Some(value)
}

#[test]
fn examples_outside_the_appendix_with_errors() {
    let who = "examples_outside_the_appendix_with_errors";
    let both = |header, value: &str| {
        [Reading::BestEffort, Reading::Strict].map(|mode| read(header, Side::Response, value, mode))
    };

    let section = "rfc7826-14-interleaved.md";
    let Some(value) = example(section, "PLAY rtsp", "RTP-Info:", who) else {
        return;
    };
    assert!(value.contains("seq=232433;"), "{value}");
    let kept = RtpInfo::new([stream(
        "rtsp://example.com/bar.file",
        SsrcInfo::from_rtptime(0x0D12_F123, 972_948_234),
    )]);
    let seq = HeaderFault::Syntax("seq");
    assert_eq!(
        both(HeaderName::RtpInfo, &value),
        [Ok((kept.into(), vec![seq.clone()])), Err(seq)]
    );

    let section = "rfc7826-04-protocol-parameters.md";
    let value = example(section, "Below are three examples", "Time-Limited=", who).unwrap();
    assert_eq!(value, "20141224T1500Z");
    let value = format!("Dynamic, Time-Limited={value}");
    let time = HeaderFault::Syntax("utc-time");
    let [best, strict] = both(HeaderName::MediaProperties, &value);
    let (kept, reports) = best.unwrap();
    assert_eq!(
        (kept.to_string().as_str(), reports),
        ("Dynamic", vec![time.clone()])
    );
    assert_eq!(strict, Err(time));

    let section = "rfc7826-13-methods.md";
    let value = example(section, "Terminate-Reason: Server-Admin", "Date:", who).unwrap();
    assert_eq!(value, "Thu, 13 Feb 1996 14:30:43 GMT");
    let tuesday = Date::new("1996-02-13T14:30:43Z".parse().unwrap()).unwrap();
    let day = vec![HeaderFault::Conflict("day-name")];
    let kept = Ok((tuesday.into(), day));
    assert_eq!(both(HeaderName::Date, &value), [kept.clone(), kept]);
}
