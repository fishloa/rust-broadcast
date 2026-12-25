//! What [`Server`] asks its client (RFC 7826 §10.2, §13.5, §13.7.2, §13.10), what it makes of the
//! answers, and what happens when requests of both sides cross.

use core::time::Duration;

use broadcast_core::damage::DamageKind;
use rtsp_runtime::StatusCode;
use rtsp_runtime::v2::{
    AcceptRanges, CSeq, ConnectionEnd, ConnectionRedirect, ContentModification, Decimal,
    FeatureTag, HeaderFault, HeaderName, Interval, MediaExtent, MediaProperties, MediaRange,
    NoAnswer, Notice, NptTime, PlayAnswer, RandomAccess, RangeFormat, Reading, Retention, RtpInfo,
    Rtsp2ServerTimings, Scale, Security, SeekStyle, ServerConfig, ServerError, ServerEvent,
    ServerMethod, ServerRequestError, ServerRequestId, SessionEnd, SessionHandle, SessionRedirect,
    SessionState, SetupAnswer, SsrcInfo, StreamInfo, Supported, TerminateCause, TerminateReason,
    TimeRange, UtcTime,
};

use super::bench::{
    Bench, MOVIE, complete, config, conn, counted, from_npt, limits, npt, play, setup, stored,
    ticket, track, uri, whole,
};
use super::client_serve::example;
use super::host::Sent;
use super::server_appendix::{meaning, typed};

const TCP: &str = "RTP/AVP/TCP;unicast;interleaved=0-1";
const NOON: &str = "2026-12-24T12:00:00Z";
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(10);
const MOMENT: Duration = Duration::from_millis(1);

fn request(method: &str, uri: &str, cseq: u32, id: &str) -> String {
    format!("{method} {uri} RTSP/2.0\nCSeq: {cseq}\nSession: {id}\n")
}

fn set_clock(bench: &mut Bench) {
    bench
        .server
        .set_wall_clock(NOON.parse().unwrap(), bench.now);
}

fn with_clock() -> Bench {
    let mut bench = Bench::connected();
    set_clock(&mut bench);
    bench
}

fn until(seconds: u64) -> TimeRange {
    TimeRange::Npt(Interval::Until(
        NptTime::at(Duration::from_secs(seconds)).unwrap(),
    ))
}

fn info(streams: &[u8]) -> RtpInfo {
    let of = |number: &u8| {
        let ssrc = SsrcInfo::new(u32::from(*number), 7, 9);
        StreamInfo::new(&uri(&track(*number)), ssrc).unwrap()
    };
    RtpInfo::new(streams.iter().map(of))
}

pub fn ended(streams: &[u8]) -> Notice {
    Notice::end_of_stream(StatusCode::Ok, "OK", until(145), info(streams)).unwrap()
}

pub fn updated() -> Notice {
    Notice::media_properties_update(stored(), whole(), from_npt(7)).unwrap()
}

pub fn slower(streams: &[u8]) -> Notice {
    let scale = Scale::forward(Decimal::new(2, 0).unwrap()).unwrap();
    Notice::scale_change(scale, from_npt(7), info(streams)).unwrap()
}

pub fn at_once() -> TerminateReason {
    TerminateReason::new(TerminateCause::ServerAdmin)
}

fn in_an_hour() -> TerminateReason {
    at_once().with_time(UtcTime::new("2026-12-24T13:00:00Z".parse().unwrap()).unwrap())
}

pub fn elsewhere(reason: TerminateReason) -> SessionRedirect {
    SessionRedirect::new(uri("rtsp://other.example.com/movie"), reason).unwrap()
}

impl Bench {
    /// The client answers request `cseq` of the server.
    fn reply(&mut self, number: u64, cseq: u32, status: u16) {
        self.send(number, &format!("RTSP/2.0 {status} Because\nCSeq: {cseq}"));
    }
}

fn answered(events: &[ServerEvent]) -> Vec<(ServerRequestId, u16)> {
    let of = |event: &ServerEvent| match event {
        ServerEvent::Answered {
            request, status, ..
        } => Some((*request, status.code())),
        _ => None,
    };
    events.iter().filter_map(of).collect()
}

fn unanswered(events: &[ServerEvent]) -> Vec<(ServerRequestId, NoAnswer)> {
    let of = |event: &ServerEvent| match event {
        ServerEvent::Unanswered {
            request, reason, ..
        } => Some((*request, *reason)),
        _ => None,
    };
    events.iter().filter_map(of).collect()
}

fn ends(events: &[ServerEvent]) -> Vec<(SessionHandle, SessionEnd)> {
    let of = |event: &ServerEvent| match event {
        ServerEvent::SessionEnded {
            session, reason, ..
        } => Some((*session, *reason)),
        _ => None,
    };
    events.iter().filter_map(of).collect()
}

fn disconnects(events: &[ServerEvent]) -> Vec<ConnectionEnd> {
    let of = |event: &ServerEvent| match event {
        ServerEvent::Disconnected { reason, .. } => Some(*reason),
        _ => None,
    };
    events.iter().filter_map(of).collect()
}

fn damages(events: &[ServerEvent]) -> usize {
    let is_damage = |event: &&ServerEvent| {
        matches!(event, ServerEvent::Damage { damage, .. }
            if damage.kind() == DamageKind::MetadataSkipped)
    };
    events.iter().filter(is_damage).count()
}

// --- The examples of the RFC ------------------------------------------------

/// A session of the streams `tracks`, which plays, as the server of the examples has it: its next
/// request has the number of the example.
fn like_the_example(
    first: u32,
    aggregate: &str,
    tracks: &[&str],
) -> (Bench, SessionHandle, String) {
    let config = config()
        .with_first_cseq(CSeq::new(first).unwrap())
        .with_server_header("PhonyServer/1.0")
        .unwrap();
    let mut bench = Bench::new(config);
    bench.accept(1);
    let mut id = String::new();
    for track in tracks {
        let named = if id.is_empty() {
            String::new()
        } else {
            format!("Session: {id}\n")
        };
        bench.send(
            1,
            &format!(
                "SETUP {track} RTSP/2.0\nCSeq: 1\nTransport: {TCP}\nAccept-Ranges: npt\n{named}"
            ),
        );
        let events = bench.events();
        let ServerEvent::Setup { offers, .. } = &events[0] else {
            panic!("{events:?}")
        };
        let transport = complete(&offers[0]);
        let answer = SetupAnswer::new(transport, npt(), stored(), MediaExtent::Unchanged);
        let answer = answer.unwrap().with_aggregate(uri(aggregate));
        let ticket = ticket(&events[0]).unwrap();
        bench.server.respond(ticket, answer, bench.now).unwrap();
        id = bench.responses(1)[0].session().unwrap().to_owned();
    }
    bench.send(1, &request("PLAY", aggregate, first - 1, &id));
    let play_request = ticket(&bench.events()[0]).unwrap();
    bench
        .server
        .respond(play_request, play(), bench.now)
        .unwrap();
    assert_eq!(bench.responses(1)[0].status, 200);
    let session = bench.server.sessions().next().unwrap();
    (bench, session, id)
}

/// What the server sent is what the RFC prints, by parsed value, but for `Server`, which no example
/// has and Figure 5 allows, and a `Date` where the example has none.
fn assert_is_the_example(bench: &mut Bench, id: &str, wanted: &super::appendix::Message) {
    let sent = bench.asked_one(1);
    let line = format!("{} {} RTSP/2.0", sent.method, sent.uri);
    assert_eq!(line, wanted.start_line);
    assert_eq!(sent.body, b"");
    let theirs_id = wanted.header("Session").unwrap().trim();
    let is_extra = |name: &str| {
        name.eq_ignore_ascii_case("Server")
            || name.eq_ignore_ascii_case("Content-Length")
            || name.eq_ignore_ascii_case("Date") && wanted.header("Date").is_none()
    };
    let mut ours: Vec<_> = sent
        .headers
        .iter()
        .filter(|(name, _)| !is_extra(name))
        .map(|(name, value)| {
            let value = value.replace(id, theirs_id);
            (name.to_lowercase(), meaning(name, &value))
        })
        .collect();
    let mut theirs: Vec<_> = wanted
        .headers
        .iter()
        .map(|(name, value)| (name.to_lowercase(), meaning(name, value)))
        .collect();
    ours.sort();
    theirs.sort();
    assert_eq!(ours, theirs);
}

fn set_clock_to(bench: &mut Bench, message: &super::appendix::Message) {
    let date = typed!(rtsp_runtime::v2::Date, message.header("Date").unwrap());
    let now = bench.now;
    bench.server.set_wall_clock(date.timestamp().unwrap(), now);
}

const FOO: &str = "rtsp://example.com/fizzle/foo";
const WHO: &str = "the v2 server's requests";

#[test]
fn end_of_stream_is_the_example() {
    let Some([wanted, _]) = example(WHO, "13.5.1.  ", "13.5.2.  ") else {
        return;
    };
    let tracks = [
        "rtsp://example.com/fizzle/foo/audio",
        "rtsp://example.com/fizzle/video",
    ];
    let (mut bench, session, id) = like_the_example(854, FOO, &tracks);
    let range = typed!(TimeRange, wanted.header("Range").unwrap());
    let rtp_info = typed!(RtpInfo, wanted.header("RTP-Info").unwrap());
    let notice = Notice::end_of_stream(StatusCode::Ok, "OK", range, rtp_info).unwrap();
    set_clock_to(&mut bench, &wanted);
    bench.server.notify(session, &notice, bench.now).unwrap();
    assert_is_the_example(&mut bench, &id, &wanted);
}

#[test]
fn media_properties_update_is_the_example() {
    let Some([wanted, _]) = example(WHO, "13.5.2.  ", "13.5.3.  ") else {
        return;
    };
    let (mut bench, session, id) = like_the_example(854, FOO, &["rtsp://example.com/fizzle/foo/a"]);
    let notice = Notice::media_properties_update(
        typed!(MediaProperties, wanted.header("Media-Properties").unwrap()),
        typed!(MediaRange, wanted.header("Media-Range").unwrap()),
        typed!(TimeRange, wanted.header("Range").unwrap()),
    );
    set_clock_to(&mut bench, &wanted);
    bench
        .server
        .notify(session, &notice.unwrap(), bench.now)
        .unwrap();
    assert_is_the_example(&mut bench, &id, &wanted);
}

#[test]
fn scale_change_is_the_example() {
    let Some([wanted, _]) = example(WHO, "13.5.3.  ", "13.6.  ") else {
        return;
    };
    let tracks = [
        "rtsp://example.com/fizzle/foo/audio",
        "rtsp://example.com/fizzle/foo/videotrack",
    ];
    let (mut bench, session, id) = like_the_example(854, FOO, &tracks);
    let notice = Notice::scale_change(
        typed!(Scale, wanted.header("Scale").unwrap()),
        typed!(TimeRange, wanted.header("Range").unwrap()),
        typed!(RtpInfo, wanted.header("RTP-Info").unwrap()),
    );
    let notice = notice.unwrap().with_media(
        typed!(MediaProperties, wanted.header("Media-Properties").unwrap()),
        typed!(MediaRange, wanted.header("Media-Range").unwrap()),
    );
    set_clock_to(&mut bench, &wanted);
    bench
        .server
        .notify(session, &notice.unwrap(), bench.now)
        .unwrap();
    assert_is_the_example(&mut bench, &id, &wanted);
}

#[test]
fn redirect_is_the_example() {
    let Some([wanted, _]) = example(WHO, "13.10.  ", "14.  ") else {
        return;
    };
    let (mut bench, session, id) = like_the_example(732, FOO, &["rtsp://example.com/fizzle/foo/a"]);
    let redirect = SessionRedirect::new(
        uri(wanted.header("Location").unwrap().trim()),
        typed!(TerminateReason, wanted.header("Terminate-Reason").unwrap()),
    );
    set_clock_to(&mut bench, &wanted);
    bench
        .server
        .redirect(session, &redirect.unwrap(), bench.now)
        .unwrap();
    assert_is_the_example(&mut bench, &id, &wanted);
}

/// §13.7.2: on the aggregate control URI, with `Session` and `Terminate-Reason`.
#[test]
fn a_teardown_has_what_it_needs() {
    let mut bench = Bench::connected();
    let (session, id) = bench.playing(1, 2);
    let reason = TerminateReason::new(TerminateCause::SessionTimeout)
        .with_user_message("Good night.")
        .unwrap();
    bench.server.terminate(session, &reason, bench.now).unwrap();
    let sent = bench.asked_one(1);
    assert_eq!((&*sent.method, &*sent.uri), ("TEARDOWN", MOVIE));
    assert_eq!(sent.header("Session"), Some(&*id));
    let reason = sent.header("Terminate-Reason");
    assert_eq!(reason, Some("Session-Timeout;user-msg=\"Good night.\""));
    assert_eq!(sent.header("CSeq"), Some("0"));
    assert_eq!(
        sent.header("Date"),
        None,
        "there is no clock, and none is needed"
    );
}

/// The host's spelling of the aggregate control URI is kept, and without one the only stream stands for
/// the session (§13.3).
#[test]
fn the_uri_is_that_of_the_session() {
    let aggregate = "rtsp://EXAMPLE.com:554/fizzle/Foo";
    let (mut bench, session, _) = like_the_example(5, aggregate, &["rtsp://example.com/x"]);
    bench
        .server
        .terminate(session, &at_once(), bench.now)
        .unwrap();
    // The scheme and the host are written small by the URL type.
    assert_eq!(bench.asked_one(1).uri, "rtsp://EXAMPLE.com:554/fizzle/Foo");

    let mut bench = Bench::connected();
    bench.send(1, &setup(0, TCP));
    let events = bench.events();
    let ServerEvent::Setup { offers, .. } = &events[0] else {
        panic!("{events:?}")
    };
    let answer = SetupAnswer::new(
        complete(&offers[0]),
        npt(),
        stored(),
        MediaExtent::Unchanged,
    );
    let ticket = ticket(&events[0]).unwrap();
    bench
        .server
        .respond(ticket, answer.unwrap(), bench.now)
        .unwrap();
    bench.responses(1);
    let session = bench.server.sessions().next().unwrap();
    bench
        .server
        .terminate(session, &at_once(), bench.now)
        .unwrap();
    assert_eq!(bench.asked_one(1).uri, track(0));
}

/// §18: a URI with a comma or a semicolon goes in quotes.
#[test]
fn a_location_with_parameters_is_quoted() {
    for (location, written) in [
        ("rtsp://h/a", "rtsp://h/a"),
        ("rtsp://h/a;b=1", "\"rtsp://h/a;b=1\""),
        ("rtsp://h/a,b", "\"rtsp://h/a,b\""),
    ] {
        let mut bench = with_clock();
        let (session, _) = bench.ready(1, 1);
        let redirect = SessionRedirect::new(uri(location), at_once()).unwrap();
        bench
            .server
            .redirect(session, &redirect, bench.now)
            .unwrap();
        assert_eq!(bench.asked_one(1).header("Location"), Some(written));
    }
}

/// §13.10: the scope is the connection, `*`, and a `Location` has the server and nothing else.
#[test]
fn a_redirect_of_the_connection_names_no_session() {
    let mut bench = with_clock();
    bench.ready(1, 1);
    let there = uri("rtsp://user:secret@s2.example.com:8001/movie?sig=1#x");
    let redirect = ConnectionRedirect::new(in_an_hour())
        .with_location(&there)
        .unwrap();
    bench
        .server
        .redirect_connection(conn(1), &redirect, bench.now)
        .unwrap();
    let sent = bench.asked_one(1);
    assert_eq!((&*sent.method, &*sent.uri), ("REDIRECT", "*"));
    assert_eq!(sent.header("Session"), None);
    assert_eq!(sent.header("Location"), Some("rtsp://s2.example.com:8001"));
    let reason = sent.header("Terminate-Reason");
    assert_eq!(reason, Some("Server-Admin;time=20261224T130000Z"));
    assert_eq!(sent.header("Date"), Some("Thu, 24 Dec 2026 12:00:00 +0000"));

    bench
        .server
        .redirect_connection(conn(1), &ConnectionRedirect::new(at_once()), bench.now)
        .unwrap();
    assert_eq!(bench.asked_one(1).header("Location"), None);
}

// --- What cannot be built or sent -------------------------------------------

#[test]
fn what_the_rfc_makes_mandatory_cannot_be_left_out() {
    use ServerRequestError::{
        Header, ImplicitEnd, ImplicitStart, Location, Missing, RtpInfo as Info, Status,
    };
    let query = RtpInfo::query;
    let only = |ssrc: SsrcInfo| RtpInfo::new([StreamInfo::new(&uri(MOVIE), ssrc).unwrap()]);
    let no_seq = || only(SsrcInfo::from_rtptime(1, 2));
    let no_time = || only(SsrcInfo::from_seq(1, 2));
    let end = |status, phrase, range, info| Notice::end_of_stream(status, phrase, range, info);
    let now = TimeRange::Npt(Interval::Until(NptTime::Now));
    let since_now = TimeRange::Npt(Interval::From(NptTime::Now));
    let nothing = MediaProperties::query;
    let two = Scale::forward(Decimal::new(2, 0).unwrap()).unwrap();
    let ok = StatusCode::Ok;
    let refused = [
        (
            end(StatusCode::Continue, "x", until(1), info(&[0])),
            Status(StatusCode::Continue),
        ),
        (
            end(ok, "", until(1), info(&[0])),
            Header(HeaderFault::Syntax("reason")),
        ),
        (
            end(ok, "a\r\nb", until(1), info(&[0])),
            Header(HeaderFault::Syntax("reason")),
        ),
        (end(ok, "x", from_npt(1), info(&[0])), ImplicitEnd),
        (end(ok, "x", now, info(&[0])), ImplicitEnd),
        (
            end(ok, "x", until(1), query()),
            Missing(HeaderName::RtpInfo),
        ),
        (end(ok, "x", until(1), no_seq()), Info("seq")),
        (
            Notice::media_properties_update(nothing(), whole(), from_npt(1)),
            Missing(HeaderName::MediaProperties),
        ),
        (
            Notice::media_properties_update(stored(), MediaRange::query(), from_npt(1)),
            Missing(HeaderName::MediaRange),
        ),
        (
            Notice::media_properties_update(stored(), whole(), until(1)),
            ImplicitStart,
        ),
        (
            Notice::scale_change(two, since_now, info(&[0])),
            ImplicitStart,
        ),
        (
            Notice::scale_change(two, from_npt(1), query()),
            Missing(HeaderName::RtpInfo),
        ),
        (
            Notice::scale_change(two, from_npt(1), no_time()),
            Info("rtptime"),
        ),
        (
            slower(&[0]).with_media(nothing(), whole()),
            Missing(HeaderName::MediaProperties),
        ),
        (
            slower(&[0]).with_media(stored(), MediaRange::query()),
            Missing(HeaderName::MediaRange),
        ),
    ];
    for (at, (built, wanted)) in refused.into_iter().enumerate() {
        assert_eq!(built.unwrap_err(), wanted, "{at}");
    }
    for location in ["rtsp://h", "rtsp://h/", "rtsp:/x", "data:x"] {
        let redirect = SessionRedirect::new(uri(location), at_once());
        assert_eq!(redirect.unwrap_err(), Location, "{location}");
    }
    let nowhere = ConnectionRedirect::new(at_once()).with_location(&uri("data:x"));
    assert_eq!(nowhere.unwrap_err(), Location);
}

/// What a notice needs of the session, checked before anything is sent.
#[test]
fn a_notice_has_to_fit_the_session() {
    use ServerRequestError::{Missing, RangeFormat as Format, Streams};
    let clock = TimeRange::Clock(Interval::Until(
        UtcTime::new(NOON.parse().unwrap()).unwrap(),
    ));
    let clock_end = Notice::end_of_stream(StatusCode::Ok, "OK", clock, info(&[0, 1])).unwrap();
    let since_noon = TimeRange::Clock(Interval::From(UtcTime::new(NOON.parse().unwrap()).unwrap()));
    let clock_update = Notice::media_properties_update(stored(), whole(), since_noon.clone());
    let other_media =
        Notice::media_properties_update(stored(), MediaRange::new([since_noon]), from_npt(1));
    let foreign = StreamInfo::new(&uri("rtsp://example.com/x"), SsrcInfo::new(1, 2, 3)).unwrap();
    let two = info(&[0, 1]);
    let three = two.streams().iter().cloned().chain([foreign]);
    let three = Notice::end_of_stream(StatusCode::Ok, "OK", until(1), RtpInfo::new(three));
    let cases = [
        (clock_end, Format),
        (clock_update.unwrap(), Format),
        (other_media.unwrap(), Missing(HeaderName::MediaRange)),
        (ended(&[0]), Streams),
        (ended(&[1, 2]), Streams),
        (three.unwrap(), Streams),
        (slower(&[1]), Streams),
    ];
    for (at, (notice, wanted)) in cases.into_iter().enumerate() {
        let mut bench = with_clock();
        let (session, _) = bench.playing(1, 2);
        let sent = bench.server.notify(session, &notice, bench.now);
        let Err(ServerError::Request(error)) = sent else {
            panic!("{at}: {sent:?}")
        };
        assert_eq!(error, wanted, "{at}");
        assert_eq!(bench.asked(1).0, [], "{at}");
        bench
            .server
            .notify(session, &ended(&[1, 0]), bench.now)
            .unwrap();
        assert_eq!(bench.asked_one(1).cseq(), 0, "no number was used");
    }
}

/// §13.5.1: "with the timescale that was used by the server in the PLAY response", although the client
/// reads others as well.
#[test]
fn an_end_is_in_the_format_of_the_play_answer() {
    let mut bench = Bench::connected();
    let both = "Accept-Ranges: npt, clock\n";
    bench.send(1, &setup(0, TCP).replace("Accept-Ranges: npt\n", both));
    let events = bench.events();
    let ServerEvent::Setup { offers, .. } = &events[0] else {
        panic!("{events:?}")
    };
    let formats = AcceptRanges::new([RangeFormat::Npt, RangeFormat::Clock]).unwrap();
    let transport = complete(&offers[0]);
    let answer = SetupAnswer::new(transport, formats, stored(), MediaExtent::Unchanged);
    let question = ticket(&events[0]).unwrap();
    let now = bench.now;
    bench
        .server
        .respond(question, answer.unwrap(), now)
        .unwrap();
    let id = bench.responses(1)[0].session().unwrap().to_owned();
    let session = bench.server.sessions().next().unwrap();
    assert_eq!(bench.server.time_format(session), None);
    bench.ask(1, &request("PLAY", &track(0), 1, &id));
    assert_eq!(bench.server.time_format(session), Some(&RangeFormat::Npt));
    let noon = UtcTime::new(NOON.parse().unwrap()).unwrap();
    let clock = TimeRange::Clock(Interval::Until(noon));
    let clock = Notice::end_of_stream(StatusCode::Ok, "OK", clock, info(&[0])).unwrap();
    let refused = bench.server.notify(session, &clock, now);
    assert!(matches!(
        refused,
        Err(ServerError::Request(ServerRequestError::RangeFormat))
    ));
    bench.server.notify(session, &ended(&[0]), now).unwrap();
}

/// §13.5.1: one stream may end before the others, by its own URI.
#[test]
fn one_stream_can_end_by_itself() {
    let mut bench = Bench::connected();
    let (session, _) = bench.playing(1, 2);
    let streams = bench.server.streams(session);
    let notice = ended(&[1]).for_stream(streams[1].0);
    bench.server.notify(session, &notice, bench.now).unwrap();
    let sent = bench.asked_one(1);
    assert_eq!(sent.uri, track(1));
    let both = ended(&[0, 1]).for_stream(streams[1].0);
    let refused = bench.server.notify(session, &both, bench.now);
    assert!(matches!(
        refused,
        Err(ServerError::Request(ServerRequestError::Streams))
    ));
    let (_, id) = bench.ready(1, 1);
    let other = bench.server.sessions().last().unwrap();
    assert_eq!(bench.server.session_id(other).unwrap().as_str(), id);
    let foreign = bench.server.streams(other)[0].0;
    let refused = bench
        .server
        .notify(session, &ended(&[0]).for_stream(foreign), bench.now);
    assert!(matches!(refused, Err(ServerError::UnknownStream(of)) if of == foreign));
}

/// §13.5.3: for time-progressing media both headers "MUST be included".
#[test]
fn a_new_scale_of_live_media_tells_what_there_is() {
    let mut bench = with_clock();
    let (session, _) = bench.playing(1, 1);
    let live = MediaProperties::new(
        RandomAccess::NoSeeking,
        ContentModification::TimeProgressing,
        Retention::Unlimited,
    );
    bench
        .server
        .notify(session, &slower(&[0]), bench.now)
        .unwrap();
    assert_eq!(bench.asked_one(1).header("Media-Properties"), None);
    let update = Notice::media_properties_update(live.clone(), whole(), from_npt(1)).unwrap();
    bench.server.notify(session, &update, bench.now).unwrap();
    bench.asked_one(1);
    // The media is time-progressing from here on.
    let refused = bench.server.notify(session, &slower(&[0]), bench.now);
    assert!(matches!(
        refused,
        Err(ServerError::Request(ServerRequestError::Missing(
            HeaderName::MediaProperties
        )))
    ));
    let whole_story = slower(&[0]).with_media(live, whole()).unwrap();
    bench
        .server
        .notify(session, &whole_story, bench.now)
        .unwrap();
    assert!(bench.asked_one(1).header("Media-Range").is_some());
}

/// §13.5.1: the format of the PLAY answer, the number of the last PLAY that was carried out, and the
/// scale "if the scale value is not 1".
#[test]
fn an_end_is_that_of_the_last_play() {
    let scale = Supported::new([FeatureTag::PlayScale]).unwrap();
    let mut bench = Bench::new(config().with_supported(scale));
    bench.accept(1);
    let (session, id) = bench.ready(1, 1);
    let two = Scale::forward(Decimal::new(2, 0).unwrap()).unwrap();
    let start = |bench: &mut Bench, cseq, scale: Option<Scale>| {
        let asked = scale.map_or(String::new(), |scale| format!("Scale: {scale}\n"));
        bench.send(1, &(request("PLAY", MOVIE, cseq, &id) + &asked));
        let mut answer =
            PlayAnswer::new(from_npt(0), SeekStyle::Rap, MediaExtent::Unchanged).unwrap();
        if let Some(scale) = scale {
            answer = answer.with_scale(scale);
        }
        let ticket = ticket(&bench.events()[0]).unwrap();
        bench.server.respond(ticket, answer, bench.now).unwrap();
        bench.responses(1);
    };
    let told = |bench: &mut Bench| {
        bench
            .server
            .notify(session, &ended(&[0]), bench.now)
            .unwrap();
        let sent = bench.asked_one(1);
        let of = |name| sent.header(name).map(str::to_owned);
        (of("Request-Status").unwrap(), of("Scale"))
    };
    let status = |cseq| format!("cseq={cseq} status=200 reason=\"OK\"");
    start(&mut bench, 20, None);
    assert_eq!(told(&mut bench), (status(20), None));
    start(&mut bench, 21, Some(two));
    assert_eq!(told(&mut bench), (status(21), Some("2".to_owned())));
    // A PLAY that is refused is not the one that plays.
    bench.send(1, &(request("PLAY", &track(9), 22, &id)));
    bench.serve();
    assert_eq!(bench.responses(1)[0].status, 404);
    assert_eq!(told(&mut bench), (status(21), Some("2".to_owned())));
    set_clock(&mut bench);
    let normal = Notice::scale_change(Scale::NORMAL, from_npt(9), info(&[0])).unwrap();
    bench.server.notify(session, &normal, bench.now).unwrap();
    bench.asked_one(1);
    assert_eq!(told(&mut bench), (status(21), None));
}

#[test]
fn a_notice_is_for_a_session_that_plays() {
    let mut bench = with_clock();
    let (session, id) = bench.ready(1, 1);
    for state in [SessionState::Ready, SessionState::Ready] {
        assert_eq!(bench.server.state(session), Some(state));
        for notice in [ended(&[0]), updated(), slower(&[0])] {
            let refused = bench.server.notify(session, &notice, bench.now);
            assert!(matches!(refused, Err(ServerError::SessionNotPlaying(of)) if of == session));
        }
        // The second time after a PLAY and a PAUSE.
        bench.ask(1, &request("PLAY", MOVIE, 1, &id));
        bench
            .server
            .notify(session, &ended(&[0]), bench.now)
            .unwrap();
        bench.asked_one(1);
        // App. B.4: it stays in Play.
        assert_eq!(bench.server.state(session), Some(SessionState::Play));
        bench.ask(1, &request("PAUSE", MOVIE, 1, &id));
    }
}

/// §13.5.2, §13.5.3 and §13.10 make `Date` mandatory. The end of a stream and a TEARDOWN do without.
#[test]
fn a_server_without_a_clock_cannot_say_everything() {
    let mut bench = Bench::connected();
    let (session, _) = bench.playing(1, 1);
    let now = bench.now;
    let server = &mut bench.server;
    let refused = [
        server.notify(session, &updated(), now),
        server.notify(session, &slower(&[0]), now),
        server.redirect(session, &elsewhere(at_once()), now),
        server.redirect_connection(conn(1), &ConnectionRedirect::new(at_once()), now),
        server.terminate(session, &in_an_hour(), now),
        server.terminate_connection(conn(1), &in_an_hour(), now),
    ];
    for refused in refused {
        assert!(
            matches!(refused, Err(ServerError::NoWallClock)),
            "{refused:?}"
        );
    }
    assert_eq!(bench.asked(1).0, []);
    assert_eq!(bench.server.state(session), Some(SessionState::Play));
    let now = bench.now;
    bench.server.notify(session, &ended(&[0]), now).unwrap();
    bench.server.terminate(session, &at_once(), now).unwrap();
    assert_eq!(bench.asked(1).0.len(), 2);
}

// --- No connection ----------------------------------------------------------

/// §10.2: "A server that attempts to send a request to a client that has no connection currently to the
/// server SHALL discard the request." It does not come up later either, when there is one.
#[test]
fn a_request_without_a_connection_is_never_sent() {
    let mut bench = with_clock();
    let (session, id) = bench.playing(1, 1);
    let before = bench.now;
    bench.server.on_closed(conn(1), before).unwrap();
    bench.events();
    let attempt = |bench: &mut Bench| {
        let now = bench.now;
        let server = &mut bench.server;
        [
            server.notify(session, &ended(&[0]), now),
            server.notify(session, &updated(), now),
            server.notify(session, &slower(&[0]), now),
            server.redirect(session, &elsewhere(at_once()), now),
            server.redirect(session, &elsewhere(in_an_hour()), now),
            server.terminate(session, &at_once(), now),
        ]
    };
    for refused in attempt(&mut bench) {
        assert!(
            matches!(refused, Err(ServerError::NoConnection(of)) if of == session),
            "{refused:?}"
        );
    }
    let gone = bench
        .server
        .terminate_connection(conn(1), &at_once(), bench.now);
    assert!(matches!(gone, Err(ServerError::UnknownConnection(_))));
    // Another connection of the same client is not that of the session yet.
    bench.accept(2);
    assert!(matches!(
        bench.server.terminate(session, &at_once(), bench.now),
        Err(ServerError::NoConnection(_))
    ));
    assert_eq!(bench.server.state(session), Some(SessionState::Play));
    assert_eq!(bench.events(), []);

    bench.send(2, &request("SET_PARAMETER", MOVIE, 1, &id));
    let (asked, answers) = bench.asked(2);
    assert_eq!((asked, answers.len()), (vec![], 1));
    for _ in 0..5 {
        bench.wait(Duration::from_secs(11));
        bench.send(2, &request("SET_PARAMETER", MOVIE, 1, &id));
        assert_eq!(bench.asked(2).0, []);
    }
    assert_eq!(bench.events(), []);
    // And now one can be sent, with the first number of this connection.
    bench
        .server
        .terminate(session, &at_once(), bench.now)
        .unwrap();
    assert_eq!(bench.asked_one(2).cseq(), 0);
}

/// §10.2: "the most recently used client-to-server connection", and a number series for each (§18.20).
#[test]
fn a_request_goes_to_the_connection_that_was_used_last() {
    let mut bench = Bench::connected();
    let (session, id) = bench.playing(1, 1);
    bench.accept(2);
    for (number, cseq) in [(1, 0), (2, 0), (1, 1), (2, 1), (2, 2)] {
        bench.ask(number, &request("SET_PARAMETER", MOVIE, 1, &id));
        bench
            .server
            .notify(session, &ended(&[0]), bench.now)
            .unwrap();
        assert_eq!(bench.asked_one(number).cseq(), cseq);
        assert_eq!(bench.asked(3 - number).0, []);
    }
}

/// An answer can come over the connection the request went to only.
#[test]
fn numbers_of_two_connections_do_not_mix() {
    let mut bench = Bench::connected();
    let (session, id) = bench.playing(1, 1);
    let request = |bench: &mut Bench| {
        let now = bench.now;
        bench.server.notify(session, &ended(&[0]), now).unwrap()
    };
    let first = request(&mut bench);
    bench.accept(2);
    bench.ask(
        2,
        &format!("SET_PARAMETER {MOVIE} RTSP/2.0\nCSeq: 1\nSession: {id}\n"),
    );
    let second = request(&mut bench);
    bench.seen.clear();
    bench.reply(2, 0, 200);
    bench.reply(1, 0, 465);
    assert_eq!(answered(&bench.events()), [(second, 200), (first, 465)]);
}

/// A client that says `Connection: close` hears nothing any more, and a connection that is over is none.
#[test]
fn a_connection_that_is_ending_carries_nothing() {
    let mut bench = with_clock();
    let (session, id) = bench.playing(1, 1);
    bench.send(
        1,
        &(request("PAUSE", MOVIE, 1, &id) + "Connection: close\n"),
    );
    let refused = bench.server.notify(session, &ended(&[0]), bench.now);
    assert!(matches!(refused, Err(ServerError::NoConnection(_))));
    let all = ConnectionRedirect::new(at_once());
    let refused = bench.server.redirect_connection(conn(1), &all, bench.now);
    assert!(matches!(refused, Err(ServerError::ConnectionEnding(_))));
    bench.serve();
    // Closed, and the host has not been told yet.
    let refused = bench.server.redirect_connection(conn(1), &all, bench.now);
    assert!(matches!(refused, Err(ServerError::ConnectionEnding(_))));
    bench.responses(1);
    let refused = bench.server.redirect_connection(conn(1), &all, bench.now);
    assert!(matches!(refused, Err(ServerError::UnknownConnection(_))));
}

// --- Answers ----------------------------------------------------------------

/// Answers are paired by number, in whatever order they come (§18.20).
#[test]
fn answers_come_in_any_order() {
    let mut bench = Bench::connected();
    let (session, _) = bench.playing(1, 1);
    let sent: Vec<_> = (0..3)
        .map(|_| {
            let now = bench.now;
            bench.server.notify(session, &ended(&[0]), now).unwrap()
        })
        .collect();
    let numbers: Vec<_> = bench.asked(1).0.iter().map(|sent| sent.cseq()).collect();
    assert_eq!(numbers, [0, 1, 2]);
    for (cseq, status) in [(1, 200), (0, 501), (2, 299)] {
        bench.reply(1, cseq, status);
    }
    let events = bench.events();
    let wanted = [(sent[1], 200), (sent[0], 501), (sent[2], 299)];
    assert_eq!(answered(&events), wanted);
    let ServerEvent::Answered {
        connection,
        session: of,
        method,
        ..
    } = &events[0]
    else {
        panic!("{events:?}")
    };
    assert_eq!((*connection, *of), (conn(1), Some(session)));
    assert_eq!(*method, ServerMethod::PlayNotify);
}

/// What is no answer is passed over and told, and the request goes on waiting.
#[test]
fn a_wrong_answer_is_none() {
    let mut bench = Bench::connected();
    let (session, _) = bench.playing(1, 1);
    let sent = bench
        .server
        .notify(session, &ended(&[0]), bench.now)
        .unwrap();
    bench.asked_one(1);
    let wrong = [
        "RTSP/2.0 200 OK\nCSeq: 1",
        "RTSP/2.0 200 OK",
        "RTSP/2.0 200 OK\nCSeq: x",
        "RTSP/2.0 200 OK\nCSeq: 0\nCSeq: 0",
        "RTSP/3.0 200 OK\nCSeq: 0",
        "RTSP/2.0 2000 OK\nCSeq: 0",
        "RTSP/2.0 99 OK\nCSeq: 0",
        "RTSP/2.0 0200 OK\nCSeq: 0",
        "RTSP/2.0\nCSeq: 0",
    ];
    for text in wrong {
        bench.send(1, text);
        let events = bench.events();
        assert_eq!(
            (damages(&events), events.len()),
            (1, 1),
            "{text}: {events:?}"
        );
    }
    // The body of an answer is passed over, and the next message is read.
    let options = "OPTIONS * RTSP/2.0\r\nCSeq: 5\r\n\r\n";
    let body = "RTSP/2.0 200 OK\r\nCSeq : 0\r\nContent-Length: 3\r\n\r\nabc";
    bench.feed(1, format!("{body}{options}").as_bytes());
    assert_eq!(answered(&bench.events()), [(sent, 200)]);
    assert_eq!(bench.responses(1)[0].status, 200);
}

/// As GStreamer does it, which has no other version for its answers: taken, and told.
#[test]
fn an_answer_in_rtsp_1_0_is_one() {
    let mut bench = with_clock();
    let (session, _) = bench.playing(1, 1);
    let now = bench.now;
    let redirect = elsewhere(at_once());
    let sent = bench.server.redirect(session, &redirect, now).unwrap();
    bench.asked_one(1);
    bench.send(1, "RTSP/1.0 200 OK\nCSeq: 0");
    let events = bench.events();
    assert_eq!(
        (answered(&events), damages(&events)),
        (vec![(sent, 200)], 1)
    );
    assert_eq!(ends(&events), [(session, SessionEnd::Redirected)]);
    bench.send(1, "RTSP/1.0 200 OK\nCSeq: 0");
    assert_eq!(damages(&bench.events()), 1);
}

/// An answer that comes after its time, or again, changes nothing.
#[test]
fn an_answer_counts_once_and_in_time() {
    let mut bench = with_clock();
    let (session, _) = bench.playing(1, 1);
    let now = bench.now;
    let first = bench.server.notify(session, &ended(&[0]), now).unwrap();
    bench.reply(1, 0, 200);
    bench.reply(1, 0, 200);
    let events = bench.events();
    assert_eq!((answered(&events).len(), damages(&events)), (1, 1));

    let late = bench.server.notify(session, &ended(&[0]), now).unwrap();
    assert_ne!(first, late);
    bench.drop_written();
    bench.wait(RESPONSE_TIMEOUT - MOMENT);
    assert_eq!(bench.events(), []);
    bench.wait(MOMENT);
    assert_eq!(unanswered(&bench.events()), [(late, NoAnswer::TimedOut)]);
    bench.reply(1, 1, 200);
    let events = bench.events();
    assert_eq!((answered(&events), damages(&events)), (vec![], 1));
    assert_eq!(bench.closed.len(), 0, "the connection goes on");
    assert_eq!(bench.server.state(session), Some(SessionState::Play));
}

/// §10.4: after a 100 the requester goes on waiting. Not so for a request that a client may not put
/// off.
#[test]
fn an_interim_answer_gives_a_notice_more_time() {
    let mut bench = with_clock();
    let (session, _) = bench.playing(1, 1);
    let now = bench.now;
    let notice = bench.server.notify(session, &ended(&[0]), now).unwrap();
    let redirect = bench
        .server
        .redirect(session, &elsewhere(in_an_hour()), now)
        .unwrap();
    bench.drop_written();
    bench.wait(RESPONSE_TIMEOUT - MOMENT);
    bench.reply(1, 0, 100);
    bench.reply(1, 1, 100);
    assert_eq!(bench.events(), [], "an interim answer is no news");
    bench.wait(MOMENT);
    assert_eq!(
        unanswered(&bench.events()),
        [(redirect, NoAnswer::TimedOut)]
    );
    bench.wait(RESPONSE_TIMEOUT - 2 * MOMENT);
    assert_eq!(bench.events(), []);
    bench.wait(MOMENT);
    assert_eq!(unanswered(&bench.events()), [(notice, NoAnswer::TimedOut)]);
}

/// A connection that ends takes the requests with it, each told once.
#[test]
fn a_connection_that_ends_answers_nothing() {
    for is_host in [false, true] {
        let mut bench = with_clock();
        let (session, id) = bench.playing(1, 1);
        let now = bench.now;
        let sent = bench
            .server
            .redirect(session, &elsewhere(at_once()), now)
            .unwrap();
        if is_host {
            bench.server.disconnect(conn(1), now).unwrap();
        } else {
            bench.server.on_closed(conn(1), now).unwrap();
        }
        let events = bench.events();
        let lost = [(sent, NoAnswer::ConnectionEnded)];
        assert_eq!(unanswered(&events), lost);
        // Nobody knows whether the client has seen it, so the session stays.
        assert_eq!(ends(&events), []);
        bench.accept(2);
        let got = bench.ask(2, &request("SET_PARAMETER", MOVIE, 1, &id));
        assert_eq!(got.status, 200);
        bench.wait(RESPONSE_TIMEOUT);
        assert_eq!(unanswered(&bench.events()), []);
    }
}

// --- REDIRECT ---------------------------------------------------------------

/// §13.10: without a time the session is over with the 2xx, and the RFC allows the same when there is no
/// answer. A client that refuses keeps it.
#[test]
fn an_immediate_redirect_ends_the_session_with_the_answer() {
    for (status, is_over) in [
        (Some(200), true),
        (Some(204), true),
        (None, true),
        (Some(302), false),
        (Some(454), false),
        (Some(501), false),
    ] {
        let mut bench = with_clock();
        let (session, id) = bench.playing(1, 1);
        let now = bench.now;
        bench
            .server
            .redirect(session, &elsewhere(at_once()), now)
            .unwrap();
        bench.asked_one(1);
        assert_eq!(bench.server.state(session), Some(SessionState::Play));
        match status {
            Some(status) => bench.reply(1, 0, status),
            None => {
                bench.wait(RESPONSE_TIMEOUT - MOMENT);
                assert_eq!(bench.server.state(session), Some(SessionState::Play));
                bench.wait(MOMENT);
            }
        }
        let wanted = if is_over {
            vec![(session, SessionEnd::Redirected)]
        } else {
            vec![]
        };
        assert_eq!(ends(&bench.events()), wanted, "{status:?}");
        let got = bench.ask(1, &request("PAUSE", MOVIE, 5, &id));
        let wanted = if is_over { 454 } else { 200 };
        assert_eq!(got.status, wanted, "{status:?}");
        assert!(bench.closed.is_empty());
    }
}

/// The client went on over another connection, so it never saw the REDIRECT, and keeps the session. A 200
/// over the old one ends it all the same.
#[test]
fn a_client_that_has_moved_does_not_lose_its_session() {
    for is_answered in [false, true] {
        let mut bench = with_clock();
        let (session, id) = bench.playing(1, 1);
        let now = bench.now;
        let sent = bench
            .server
            .redirect(session, &elsewhere(at_once()), now)
            .unwrap();
        bench.asked_one(1);
        bench.accept(2);
        bench.ask(2, &request("SET_PARAMETER", MOVIE, 1, &id));
        if is_answered {
            bench.reply(1, 0, 200);
        } else {
            bench.wait(RESPONSE_TIMEOUT);
        }
        let events = bench.events();
        assert_eq!(answered(&events).len(), usize::from(is_answered));
        let told = [(sent, NoAnswer::TimedOut)];
        assert_eq!(unanswered(&events), told[usize::from(is_answered)..]);
        let is_there = bench.server.state(session).is_some();
        assert_eq!(is_there, !is_answered);
    }
}

/// With a time the client ends it, and until then it is a session like any other.
#[test]
fn a_redirect_for_later_changes_nothing_now() {
    for status in [Some(200), None] {
        let mut bench = with_clock();
        let (session, id) = bench.playing(1, 1);
        let now = bench.now;
        bench
            .server
            .redirect(session, &elsewhere(in_an_hour()), now)
            .unwrap();
        bench
            .server
            .redirect_connection(conn(1), &ConnectionRedirect::new(in_an_hour()), now)
            .unwrap();
        bench.asked(1);
        match status {
            Some(status) => (0..2).for_each(|cseq| bench.reply(1, cseq, status)),
            None => bench.wait(RESPONSE_TIMEOUT),
        }
        assert_eq!(ends(&bench.events()), []);
        assert_eq!(bench.ask(1, &request("PAUSE", MOVIE, 5, &id)).status, 200);
        assert_eq!(
            bench.ask(1, &request("TEARDOWN", MOVIE, 6, &id)).status,
            200
        );
        assert_eq!(ends(&bench.seen), [(session, SessionEnd::TornDown)]);
        assert!(bench.closed.is_empty());
    }
}

/// §13.10: "all sessions and pending requests being managed via the connection". The one that a request
/// names which is still in the queue is one of them; the one that has gone to another connection is not.
#[test]
fn a_redirected_connection_takes_its_sessions_with_it() {
    for is_answered in [true, false] {
        let mut bench = with_clock();
        let (first, _) = bench.playing(1, 1);
        bench.send(1, &setup(1, "RTP/AVP/TCP;unicast;interleaved=4-5"));
        bench.serve();
        bench.responses(1);
        let second = bench.server.sessions().last().unwrap();
        bench.accept(2);
        bench.accept(3);
        let (stays, stays_id) = bench.ready(1, 1);
        bench.ask(2, &request("SET_PARAMETER", MOVIE, 1, &stays_id));
        let (comes, comes_id) = bench.ready(3, 1);
        bench.server.on_closed(conn(3), bench.now).unwrap();
        bench.events();

        let now = bench.now;
        bench
            .server
            .redirect_connection(conn(1), &ConnectionRedirect::new(at_once()), now)
            .unwrap();
        bench.asked_one(1);
        // The host has a question, and behind it waits a request for a session that is nowhere.
        bench.send(1, &format!("DESCRIBE {MOVIE} RTSP/2.0\nCSeq: 7"));
        bench.send(1, &request("SET_PARAMETER", MOVIE, 8, &comes_id));
        let question = ticket(&bench.events()[0]).unwrap();
        if is_answered {
            bench.reply(1, 0, 200);
        } else {
            bench.wait(RESPONSE_TIMEOUT);
        }
        let events = bench.events();
        let cancelled = |event: &&ServerEvent| **event == ServerEvent::Cancelled(question);
        assert_eq!(events.iter().filter(cancelled).count(), 1);
        let mut over = ends(&events);
        over.sort_by_key(|(session, _)| *session);
        let redirected = |session| (session, SessionEnd::Redirected);
        assert_eq!(over, [first, second, comes].map(redirected));
        assert_eq!(disconnects(&events), [ConnectionEnd::Redirected]);
        assert_eq!(bench.server.sessions().collect::<Vec<_>>(), [stays]);
        let after = bench.asked(1);
        let interim = after.1.iter().all(|got| got.status == 100);
        assert!(after.0.is_empty() && interim, "{after:?}");
        assert!(bench.closed.contains(&conn(1)));
    }
}

/// A client that does not go keeps its connection and its sessions.
#[test]
fn a_connection_that_refuses_to_go_stays() {
    let mut bench = with_clock();
    let (session, id) = bench.playing(1, 1);
    let now = bench.now;
    bench
        .server
        .redirect_connection(conn(1), &ConnectionRedirect::new(at_once()), now)
        .unwrap();
    bench.asked_one(1);
    bench.reply(1, 0, 501);
    assert_eq!(answered(&bench.events()).len(), 1);
    assert_eq!(bench.server.state(session), Some(SessionState::Play));
    assert_eq!(bench.ask(1, &request("PAUSE", MOVIE, 5, &id)).status, 200);
}

/// REDIRECT, and then what the client had already sent.
#[test]
fn a_request_that_crosses_a_redirect() {
    let mut bench = with_clock();
    let (session, id) = bench.playing(1, 1);
    let now = bench.now;
    bench
        .server
        .redirect(session, &elsewhere(at_once()), now)
        .unwrap();
    bench.asked_one(1);
    // The PAUSE was sent before the REDIRECT arrived. It is carried out, as nothing has ended yet.
    assert_eq!(bench.ask(1, &request("PAUSE", MOVIE, 5, &id)).status, 200);
    // The next PLAY is at the host when the 200 comes.
    bench.send(1, &request("PLAY", MOVIE, 6, &id));
    let play = ticket(&bench.events()[0]).unwrap();
    bench.send(1, &request("PAUSE", MOVIE, 7, &id));
    bench.reply(1, 0, 200);
    let events = bench.events();
    assert!(events.contains(&ServerEvent::Cancelled(play)));
    assert_eq!(ends(&events), [(session, SessionEnd::Redirected)]);
    let got = bench.responses(1);
    let got: Vec<_> = got.iter().map(|got| (got.cseq(), got.status)).collect();
    assert_eq!(got, [(6, 454), (7, 454)]);
}

// --- TEARDOWN ---------------------------------------------------------------

/// The session is over at once, and nothing depends on the answer.
#[test]
fn a_terminated_session_is_over_whatever_the_client_says() {
    for status in [Some(200), Some(454), Some(501), None] {
        let mut bench = Bench::connected();
        let (session, id) = bench.playing(1, 1);
        let stream = bench.server.streams(session)[0].0;
        let sent = bench
            .server
            .terminate(session, &at_once(), bench.now)
            .unwrap();
        assert_eq!(
            ends(&bench.events()),
            [(session, SessionEnd::TerminatedByServer)]
        );
        assert_eq!(bench.server.state(session), None);
        assert!(bench.server.send_rtp(stream, b"x").is_err());
        let twice = bench.server.terminate(session, &at_once(), bench.now);
        assert!(matches!(twice, Err(ServerError::UnknownSession(_))));
        bench.asked_one(1);
        match status {
            Some(status) => {
                bench.reply(1, 0, status);
                assert_eq!(answered(&bench.events()), [(sent, status)]);
            }
            None => {
                bench.wait(RESPONSE_TIMEOUT);
                let events = bench.events();
                assert_eq!(unanswered(&events), [(sent, NoAnswer::TimedOut)]);
                // The connection has had no session for as long as it may.
                assert_eq!(disconnects(&events), [ConnectionEnd::Idle]);
                continue;
            }
        }
        let got = bench.ask(1, &request("PLAY", MOVIE, 5, &id));
        assert_eq!(got.status, 454, "{status:?}");
    }
}

/// A PLAY of the client and the TEARDOWN of the server cross: the PLAY is 454, whether it was at the host
/// already or comes later.
#[test]
fn a_teardown_crosses_a_play() {
    let mut bench = Bench::connected();
    let (session, id) = bench.ready(1, 1);
    bench.send(1, &request("PLAY", MOVIE, 5, &id));
    let play = ticket(&bench.events()[0]).unwrap();
    bench
        .server
        .terminate(session, &at_once(), bench.now)
        .unwrap();
    bench.send(1, &request("PLAY", MOVIE, 6, &id));
    let events = bench.events();
    assert!(events.contains(&ServerEvent::Cancelled(play)));
    let late = bench.server.respond(play, super::bench::play(), bench.now);
    assert!(matches!(late, Err(ServerError::UnknownRequest(_))));
    let (asked, answers) = bench.asked(1);
    assert_eq!(asked[0].method, "TEARDOWN");
    let answers: Vec<_> = answers.iter().map(|got| (got.cseq(), got.status)).collect();
    assert_eq!(answers, [(5, 454), (6, 454)]);
}

/// Both sides end the session at the same time: each gets an answer, and nothing is left.
#[test]
fn both_sides_tear_down() {
    let mut bench = Bench::connected();
    let (session, id) = bench.playing(1, 1);
    let sent = bench
        .server
        .terminate(session, &at_once(), bench.now)
        .unwrap();
    bench.send(1, &request("TEARDOWN", MOVIE, 5, &id));
    // The client has no such session any more either.
    bench.reply(1, 0, 454);
    let events = bench.events();
    assert_eq!(ends(&events), [(session, SessionEnd::TerminatedByServer)]);
    assert_eq!(answered(&events), [(sent, 454)]);
    assert_eq!(bench.asked(1).1[0].status, 454);
    assert_eq!(bench.server.sessions().count(), 0);
}

/// §13.7.2: `*` ends "all sessions and pending requests". What the client sent meanwhile is not looked
/// at, and the connection ends with the answer, or without.
#[test]
fn a_connection_is_terminated_with_everything_on_it() {
    for is_answered in [true, false] {
        let mut bench = Bench::connected();
        let (first, id) = bench.playing(1, 1);
        let (second, _) = bench.ready(1, 1);
        bench.send(1, &request("PAUSE", MOVIE, 5, &id));
        bench.send(1, &request("PLAY", MOVIE, 6, &id));
        let pause = ticket(&bench.events()[0]).unwrap();
        let sent = bench
            .server
            .terminate_connection(conn(1), &at_once(), bench.now)
            .unwrap();
        let events = bench.events();
        assert!(events.contains(&ServerEvent::Cancelled(pause)));
        let terminated = |session| (session, SessionEnd::TerminatedByServer);
        assert_eq!(ends(&events), [first, second].map(terminated));
        let teardown = bench.asked_one(1);
        assert_eq!((&*teardown.method, &*teardown.uri), ("TEARDOWN", "*"));
        assert_eq!(teardown.header("Session"), None);

        bench.send(1, &setup(0, TCP));
        bench.send(1, "NONSENSE * RTSP/2.0\nCSeq: 1");
        bench.wait(RESPONSE_TIMEOUT - MOMENT);
        assert_eq!(bench.events(), [], "nobody is asked");
        assert_eq!(bench.asked(1), (vec![], vec![]));
        assert!(bench.closed.is_empty());
        let again = bench
            .server
            .terminate_connection(conn(1), &at_once(), bench.now);
        assert!(matches!(again, Err(ServerError::ConnectionEnding(_))));
        if is_answered {
            bench.reply(1, 0, 200);
        } else {
            bench.wait(MOMENT);
        }
        let events = bench.events();
        assert_eq!(disconnects(&events), [ConnectionEnd::Terminated]);
        assert_eq!(answered(&events).len(), usize::from(is_answered));
        assert_eq!(unanswered(&events).len(), usize::from(!is_answered));
        bench.responses(1);
        assert!(bench.closed.contains(&conn(1)));
        assert_eq!(bench.server.next_deadline(), None);
        let _ = sent;
    }
}

/// The client names a session in its first request over a connection, which crosses a `TEARDOWN *`. To the
/// client that session was on the connection as well, so it is over for both.
#[test]
fn a_session_that_comes_too_late_to_a_connection_ends_with_it() {
    let mut bench = Bench::connected();
    let (session, id) = bench.ready(1, 1);
    let (stays, _) = bench.ready(1, 1);
    bench.accept(2);
    bench
        .server
        .terminate_connection(conn(2), &at_once(), bench.now)
        .unwrap();
    bench.send(2, &request("SET_PARAMETER", MOVIE, 1, &id));
    bench.send(2, &request("SET_PARAMETER", MOVIE, 2, "nobody"));
    let events = bench.events();
    assert_eq!(ends(&events), [(session, SessionEnd::TerminatedByServer)]);
    assert_eq!(bench.server.sessions().collect::<Vec<_>>(), [stays]);
    let (asked, answers) = bench.asked(2);
    assert_eq!((asked.len(), answers.len()), (1, 0));
}

// --- Bounds -----------------------------------------------------------------

fn bounded(per_session: usize, sessions: usize) -> ServerConfig {
    let limits = limits()
        .with_max_unanswered_requests_per_session(per_session)
        .with_max_sessions_per_connection(sessions);
    counted(ServerConfig::new(limits, Rtsp2ServerTimings::rfc7826()).unwrap())
}

/// The caller's number for one session, and as many for each session a connection may have and once more.
#[test]
fn a_client_that_never_answers_is_asked_so_much_and_no_more() {
    let mut bench = Bench::new(bounded(2, 2));
    bench.accept(1);
    set_clock(&mut bench);
    let (first, _) = bench.playing(1, 1);
    let (second, _) = bench.playing(1, 1);
    let now = bench.now;
    let over = |sent: Result<ServerRequestId, ServerError>| match sent {
        Err(ServerError::Limit(limit)) => (limit.what, limit.limit, limit.value),
        other => panic!("{other:?}"),
    };
    for session in [first, second] {
        for _ in 0..2 {
            bench.server.notify(session, &ended(&[0]), now).unwrap();
        }
        let third = bench.server.notify(session, &ended(&[0]), now);
        assert_eq!(over(third), ("unanswered requests", 2, 3));
    }
    let all = ConnectionRedirect::new(in_an_hour());
    for _ in 0..2 {
        let sent = bench.server.redirect_connection(conn(1), &all, now);
        sent.unwrap();
    }
    let seventh = bench.server.redirect_connection(conn(1), &all, now);
    assert_eq!(over(seventh), ("unanswered requests", 6, 7));
    assert_eq!(bench.asked(1).0.len(), 6);
    // An answer makes room, and so does the time.
    bench.reply(1, 3, 200);
    let sent = bench.server.redirect_connection(conn(1), &all, now);
    sent.unwrap();
    bench.drop_written();
    bench.wait(RESPONSE_TIMEOUT);
    assert_eq!(unanswered(&bench.events()).len(), 6);
}

/// Whatever the client holds back, each of its sessions can be ended and it is told so. Of the answers
/// to that the server waits for the last ones only.
#[test]
fn a_session_can_always_be_ended() {
    let mut bench = Bench::new(bounded(2, 2));
    bench.accept(1);
    set_clock(&mut bench);
    let mut teardowns = Vec::new();
    let mut cseqs = Vec::new();
    for round in 0..6 {
        let (session, _) = bench.playing(1, 1);
        let now = bench.now;
        let sent = (0..3).take_while(|_| bench.server.notify(session, &ended(&[0]), now).is_ok());
        // The TEARDOWNs that wait take no room from the notices: six for the connection.
        assert_eq!(sent.count(), if round < 3 { 2 } else { 0 });
        // Every notice there was is put off, so none of them ever makes room.
        cseqs.extend(bench.asked(1).0.iter().map(Sent::cseq));
        for cseq in &cseqs {
            bench.reply(1, *cseq, 100);
        }
        bench.events();
        teardowns.push(bench.server.terminate(session, &at_once(), now).unwrap());
        assert_eq!(bench.server.state(session), None);
        assert_eq!(bench.asked_one(1).method, "TEARDOWN");
        let displaced = unanswered(&bench.events());
        let oldest = teardowns[..=round].iter().rev().nth(2);
        let wanted = oldest.map(|oldest| (*oldest, NoAnswer::Displaced));
        assert_eq!(displaced, Vec::from_iter(wanted));
    }
}

/// A client can put a notice off by 100 (Continue), and any request by sending so much that the server
/// stops reading. Neither goes on for longer than the caller allows.
#[test]
fn an_answer_cannot_be_put_off_for_ever() {
    const LIMIT: Duration = Duration::from_secs(25);
    let timings = Rtsp2ServerTimings::rfc7826().with_response_limit(LIMIT);
    let mut bench = Bench::new(counted(ServerConfig::new(limits(), timings).unwrap()));
    bench.accept(1);
    let (session, _) = bench.playing(1, 1);
    let sent = bench.server.notify(session, &ended(&[0]), bench.now);
    let sent = sent.unwrap();
    bench.asked(1);
    for _ in 0..4 {
        bench.wait(Duration::from_secs(6));
        bench.reply(1, 0, 100);
        assert_eq!(bench.events(), []);
    }
    bench.wait(Duration::from_secs(1) - MOMENT);
    assert_eq!(bench.events(), []);
    bench.wait(MOMENT);
    assert_eq!(unanswered(&bench.events()), [(sent, NoAnswer::TimedOut)]);
}

/// The client asks and asks while the host answers one question a second, so the server hardly ever
/// reads. The redirection takes place all the same.
#[test]
fn a_flood_does_not_put_a_redirection_off() {
    const LIMIT: u64 = 60;
    let engine = limits().engine;
    let transport = engine.transport.with_max_inbound_bytes(2_000);
    let bounds = limits()
        .with_max_queued_requests(2)
        .with_engine(engine.with_transport(transport));
    let config = ServerConfig::new(bounds, Rtsp2ServerTimings::rfc7826()).unwrap();
    let mut bench = Bench::new(counted(config));
    bench.accept(1);
    set_clock(&mut bench);
    let (session, _) = bench.ready(1, 1);
    let now = bench.now;
    let redirect = elsewhere(at_once());
    bench.server.redirect(session, &redirect, now).unwrap();
    let flood = format!("DESCRIBE {MOVIE} RTSP/2.0\nCSeq: 1\nX: {}", "x".repeat(900));
    let mut questions = std::collections::VecDeque::new();
    for second in 1..=LIMIT {
        while !bench.stopped.contains(&conn(1)) {
            bench.send(1, &flood);
            bench.drop_written();
        }
        questions.extend(bench.events().iter().filter_map(ticket));
        assert!(bench.server.state(session).is_some(), "{second}");
        bench.wait(Duration::from_secs(1));
        if bench.server.state(session).is_some() {
            let answer = rtsp_runtime::v2::DescribeAnswer::new("text/plain", "x").unwrap();
            let question = questions.pop_front().unwrap();
            bench.server.respond(question, answer, bench.now).unwrap();
            bench.drop_written();
        }
    }
    assert_eq!(bench.server.state(session), None);
    assert_eq!(ends(&bench.events()), [(session, SessionEnd::Redirected)]);
}

/// §19.3.1: a request about a session that was made over TLS "MUST be sent in a TLS secured connection",
/// the one of the last request, or not at all.
#[test]
fn a_session_made_over_tls_is_told_nothing_without() {
    let mut bench = with_clock();
    bench.accept_from(2, super::bench::PEER, Security::Tls);
    let (session, id) = bench.playing(2, 1);
    let now = bench.now;
    bench.server.notify(session, &ended(&[0]), now).unwrap();
    bench.asked_one(2);
    bench.reply(2, 0, 200);
    let keep_alive = request("SET_PARAMETER", MOVIE, 5, &id);
    assert_eq!(bench.ask(1, &keep_alive).status, 200);
    let refused = [
        bench.server.notify(session, &ended(&[0]), now),
        bench.server.redirect(session, &elsewhere(at_once()), now),
        bench.server.terminate(session, &at_once(), now),
    ];
    for refused in refused {
        assert!(matches!(refused, Err(ServerError::NoConnection(of)) if of == session));
    }
    assert_eq!(bench.asked(1).0.len(), 0);
    assert_eq!(bench.ask(2, &keep_alive).status, 200);
    bench.server.notify(session, &ended(&[0]), now).unwrap();
    // One that was made without may go on over TLS.
    let (session, id) = bench.playing(1, 1);
    let keep_alive = request("SET_PARAMETER", MOVIE, 5, &id);
    bench.asked(2);
    assert_eq!(bench.ask(2, &keep_alive).status, 200);
    bench.server.notify(session, &ended(&[0]), now).unwrap();
}

/// A client that reads slowly has its ten seconds from when the host could write to it.
#[test]
fn the_time_to_answer_starts_when_the_request_is_taken() {
    let mut bench = with_clock();
    let (session, _) = bench.playing(1, 1);
    let now = bench.now;
    let request = bench
        .server
        .redirect(session, &elsewhere(at_once()), now)
        .unwrap();
    bench.wait(Duration::from_secs(11));
    assert_eq!(bench.events(), []);
    assert_eq!(bench.asked_one(1).method, "REDIRECT");
    bench.wait(RESPONSE_TIMEOUT - MOMENT);
    assert_eq!(bench.events(), []);
    bench.wait(MOMENT);
    let events = bench.events();
    assert_eq!(unanswered(&events), [(request, NoAnswer::TimedOut)]);
    assert_eq!(ends(&events), [(session, SessionEnd::Redirected)]);
}

/// Nobody is sent away by a REDIRECT that nobody was sent, and it is not sent later either. The limit of
/// the caller holds all the same, and everything else that waits is written in its order.
#[test]
fn a_redirection_that_was_never_written_is_taken_back() {
    const LIMIT: Duration = Duration::from_secs(60);
    /// A 100 is due.
    const LONG: Duration = Duration::from_secs(5);
    for is_whole in [false, true] {
        let mut bench = with_clock();
        let (session, id) = bench.playing(1, 1);
        let stream = bench.server.streams(session)[0].0;
        let now = bench.now;
        bench.server.send_rtp(stream, b"one").unwrap();
        bench.server.notify(session, &updated(), now).unwrap();
        let redirect = if is_whole {
            let everybody = ConnectionRedirect::new(at_once());
            bench.server.redirect_connection(conn(1), &everybody, now)
        } else {
            bench.server.redirect(session, &elsewhere(at_once()), now)
        };
        bench.server.send_rtp(stream, b"two").unwrap();
        bench.wait(LIMIT / 2);
        bench.send(1, &request("DESCRIBE", MOVIE, 6, &id));
        bench.wait(LONG);
        bench.server.mark_alive(session, bench.now).unwrap();
        let later = bench.server.notify(session, &updated(), bench.now);
        bench.wait(LIMIT / 2 - LONG - MOMENT);
        assert_eq!(unanswered(&bench.events()), []);
        bench.wait(MOMENT);
        let events = bench.events();
        let given_up = unanswered(&events);
        assert_eq!(given_up[1], (redirect.unwrap(), NoAnswer::NotWritten));
        assert_eq!((given_up.len(), ends(&events)), (2, vec![]));
        assert_eq!(bench.server.state(session), Some(SessionState::Play));

        let take = |bench: &mut Bench| {
            let action = bench.server.poll(bench.now)?;
            let rtsp_runtime::v2::ServerAction::Write { bytes, .. } = action else {
                panic!("{action:?}")
            };
            let text = String::from_utf8_lossy(&bytes).into_owned();
            Some(text.split(' ').next().unwrap().to_owned())
        };
        let mut taken: Vec<_> = (0..4).filter_map(|_| take(&mut bench)).collect();
        // The 100 is taken, so the next one is due in its time.
        bench.wait(LONG);
        taken.extend(take(&mut bench));
        // The notice has its time from now, and not from the write behind it.
        bench.wait(LONG / 2);
        taken.extend(core::iter::from_fn(|| take(&mut bench)));
        let frame = |text: &str| format!("$\0\0\u{3}{text}");
        let wanted = [
            &frame("one"),
            "PLAY_NOTIFY",
            &frame("two"),
            "RTSP/2.0",
            "PLAY_NOTIFY",
            "RTSP/2.0",
        ];
        assert_eq!(taken, wanted);
        bench.server.mark_alive(session, bench.now).unwrap();
        bench.wait(RESPONSE_TIMEOUT - LONG / 2 - MOMENT);
        assert_eq!(unanswered(&bench.events()), []);
        bench.wait(MOMENT);
        let late = unanswered(&bench.events());
        assert_eq!(late, [(later.unwrap(), NoAnswer::TimedOut)]);
        assert!(bench.closed.is_empty());
    }
}

/// Nor is it by a request for the whole connection, which is about it too, whether the session is
/// controlled from there or a request that waits there names it. The host learns which session it is.
#[test]
fn a_connection_without_tls_is_not_left_with_a_session_made_over_tls() {
    for is_waiting in [false, true] {
        let mut bench = with_clock();
        bench.accept_from(2, super::bench::PEER, Security::Tls);
        let (secure, id) = bench.playing(2, 1);
        let (open, _) = bench.playing(1, 1);
        if is_waiting {
            bench.send(1, &format!("DESCRIBE {MOVIE} RTSP/2.0\nCSeq: 6"));
            bench.send(1, &request("PAUSE", MOVIE, 7, &id));
        } else {
            let keep_alive = request("SET_PARAMETER", MOVIE, 5, &id);
            assert_eq!(bench.ask(1, &keep_alive).status, 200);
        }
        bench.events();
        let now = bench.now;
        let refused = [
            bench.server.terminate_connection(conn(1), &at_once(), now),
            bench
                .server
                .redirect_connection(conn(1), &ConnectionRedirect::new(at_once()), now),
        ];
        for refused in refused {
            assert!(
                matches!(refused, Err(ServerError::NeedsTls(of)) if of == secure),
                "{refused:?}"
            );
        }
        assert_eq!((bench.asked(1).0, bench.events()), (vec![], vec![]));
        assert_eq!(bench.server.sessions().count(), 2);
        // The way out: end that one without a word, and the rest as usual.
        bench.server.forget(secure, now).unwrap();
        bench
            .server
            .terminate_connection(conn(1), &at_once(), now)
            .unwrap();
        assert_eq!(bench.server.state(open), None);
    }
    // Over TLS it is as it was, and a session that was made without may be on it.
    let mut bench = with_clock();
    bench.accept_from(2, super::bench::PEER, Security::Tls);
    bench.playing(2, 1);
    let (_, id) = bench.playing(1, 1);
    bench.ask(2, &request("SET_PARAMETER", MOVIE, 5, &id));
    let now = bench.now;
    bench
        .server
        .terminate_connection(conn(2), &at_once(), now)
        .unwrap();
    assert_eq!(bench.server.sessions().count(), 0);
}

/// Every `CSeq` is used once: there are nine digits (§20.2.3), and then no more requests.
#[test]
fn the_numbers_of_a_connection_can_be_used_up() {
    let last = config().with_first_cseq(CSeq::new(999_999_999).unwrap());
    let mut bench = Bench::new(last);
    bench.accept(1);
    let (session, _) = bench.playing(1, 1);
    let now = bench.now;
    bench.server.notify(session, &ended(&[0]), now).unwrap();
    assert_eq!(bench.asked_one(1).cseq(), 999_999_999);
    let refused = bench.server.notify(session, &ended(&[0]), now);
    assert!(matches!(refused, Err(ServerError::NumbersUsedUp(of)) if of == conn(1)));
    let refused = bench.server.terminate(session, &at_once(), now);
    assert!(matches!(refused, Err(ServerError::NumbersUsedUp(_))));
    assert_eq!(bench.server.state(session), Some(SessionState::Play));
}

/// §10.2: "any response messages can be processed immediately upon reception", also behind a full queue,
/// however the bytes are cut, and what is between them stays in order.
#[test]
fn answers_are_found_behind_a_full_queue() {
    let bounds = limits().with_max_queued_requests(1);
    let config = || ServerConfig::new(bounds, Rtsp2ServerTimings::rfc7826()).unwrap();
    let describe = format!("DESCRIBE {MOVIE} RTSP/2.0\r\nCSeq: 1\r\n\r\n");
    let reply =
        |cseq: u32| format!("RTSP/2.0 200 OK\r\nCSeq: {cseq}\r\nContent-Length: 2\r\n\r\n$$");
    let set = |cseq: u32| {
        format!(
            "SET_PARAMETER {MOVIE} RTSP/2.0\r\nCSeq: {cseq}\r\nContent-Type: text/parameters\r\n\
             Content-Length: 11\r\n\r\nvolume: 3\r\n"
        )
    };
    let behind = [
        set(2),
        reply(0),
        "\r\n$\x01\x00\x03abc".to_owned(),
        reply(2),
        set(3),
        reply(1),
        set(4),
    ]
    .concat();
    for cut in (1..behind.len()).step_by(3) {
        let mut bench = Bench::new(counted(config()));
        bench.accept(1);
        let (session, _) = bench.playing(1, 1);
        let now = bench.now;
        let sent: Vec<_> = (0..3)
            .map(|_| bench.server.notify(session, &ended(&[0]), now).unwrap())
            .collect();
        bench.asked(1);
        bench.feed(1, describe.as_bytes());
        let question = ticket(&bench.events()[0]).unwrap();
        for piece in [&behind[..cut], &behind[cut..]] {
            bench.feed(1, piece.as_bytes());
        }
        let events = bench.events();
        let wanted = [(sent[0], 200), (sent[2], 200), (sent[1], 200)];
        assert_eq!(answered(&events), wanted, "cut at {cut}");
        assert_eq!(events.len(), 3, "the frame waits with the requests");
        let answer = rtsp_runtime::v2::DescribeAnswer::new("text/plain", "x").unwrap();
        bench.server.respond(question, answer, now).unwrap();
        bench.serve();
        let got = bench.responses(1);
        let got: Vec<_> = got.iter().map(|got| (got.cseq(), got.status)).collect();
        assert_eq!(
            got,
            [(1, 200), (2, 200), (3, 200), (4, 200)],
            "cut at {cut}"
        );
        let frame = |event: &&ServerEvent| matches!(event, ServerEvent::Media { frame, .. } if frame.payload[..] == *b"abc");
        assert_eq!(bench.seen.iter().filter(frame).count(), 1);
    }
}

/// A queue of one request that the host has, and a notice that waits for its answer.
fn behind_a_question() -> (Bench, ServerRequestId, rtsp_runtime::v2::Ticket) {
    let bounds = limits().with_max_queued_requests(1);
    let config = ServerConfig::new(bounds, Rtsp2ServerTimings::rfc7826()).unwrap();
    let mut bench = Bench::new(counted(config));
    bench.accept(1);
    let (session, _) = bench.playing(1, 1);
    let now = bench.now;
    let sent = bench.server.notify(session, &ended(&[0]), now).unwrap();
    bench.asked_one(1);
    bench.send(1, &format!("DESCRIBE {MOVIE} RTSP/2.0\nCSeq: 1"));
    let question = ticket(&bench.events()[0]).unwrap();
    (bench, sent, question)
}

const YES: &str = "RTSP/2.0 200 OK\r\nCSeq: 0\r\n\r\n";

/// Where a message ends is what the request says that is to be answered with 400. What comes behind one
/// that does not say it is no answer, though it looks like one: another reader may have taken it for the
/// body.
#[test]
fn no_answer_is_found_behind_a_message_without_an_end() {
    let too_long = limits().engine.transport.max_message_bytes;
    for broken in [
        "OPTIONS * RTSP/2.0\r\nCSeq: 2\r\nno header\r\n\r\n".to_owned(),
        "OPTIONS *\r\nCSeq: 2\r\n\r\n".to_owned(),
        "OPTIONS * RTSP/2.0\nCSeq: 2\r\n\r\n".to_owned(),
        "OPTIONS * RTSP/2.0\r\nContent-Length: 0\r\nContent-Length: 28\r\n\r\n".to_owned(),
        "OPTIONS * RTSP/2.0\r\nContent-Length: x\r\n\r\n".to_owned(),
        // The answer behind it is behind its body, and that is over the limit.
        format!(
            "OPTIONS * RTSP/2.0\r\nCSeq: 2\r\nContent-Length: {too_long}\r\n\r\n{}",
            "x".repeat(too_long)
        ),
    ] {
        let (mut bench, _, question) = behind_a_question();
        bench.feed(1, broken.as_bytes());
        bench.feed(1, YES.as_bytes());
        let what = &broken[..broken.len().min(60)];
        assert_eq!(bench.events(), [], "{what}");
        let answer = rtsp_runtime::v2::DescribeAnswer::new("text/plain", "x").unwrap();
        bench.server.respond(question, answer, bench.now).unwrap();
        let events = bench.events();
        assert_eq!(answered(&events), [], "{what}");
        assert_eq!(disconnects(&events), [ConnectionEnd::Unreadable], "{what}");
    }
}

/// The body of a request that was refused by its head is not looked at, whatever it looks like.
#[test]
fn no_answer_is_found_in_a_body() {
    let bounds = limits().with_max_queued_requests(2);
    let config = ServerConfig::new(bounds, Rtsp2ServerTimings::rfc7826()).unwrap();
    let mut bench = Bench::new(counted(config));
    bench.accept(1);
    let (session, _) = bench.playing(1, 1);
    let now = bench.now;
    let sent = bench.server.notify(session, &ended(&[0]), now).unwrap();
    bench.asked_one(1);
    bench.send(1, &format!("DESCRIBE {MOVIE} RTSP/2.0\nCSeq: 1"));
    let question = ticket(&bench.events()[0]).unwrap();
    // Without a CSeq it is refused at once, and fills the queue.
    let refused = format!(
        "OPTIONS * RTSP/2.0\r\nContent-Length: {}\r\n\r\n",
        2 * YES.len()
    );
    let no = "RTSP/2.0 501 No\r\nCSeq: 0\r\n\r\n";
    let whole = [&refused, YES, YES, no].concat();
    for piece in whole.as_bytes().chunks(5) {
        bench.feed(1, piece);
    }
    assert_eq!(answered(&bench.events()), [(sent, 501)]);
    let answer = rtsp_runtime::v2::DescribeAnswer::new("text/plain", "x").unwrap();
    bench.server.respond(question, answer, now).unwrap();
    let got: Vec<_> = bench.responses(1).iter().map(|got| got.status).collect();
    assert_eq!(got, [200, 400]);
}

/// The place of the search belongs to one message: when that was read in its turn, the next one is
/// searched from its beginning.
#[test]
fn a_search_that_was_overtaken_begins_anew() {
    let (mut bench, sent, question) = behind_a_question();
    let long = format!(
        "DESCRIBE {MOVIE} RTSP/2.0\r\nCSeq: 2\r\nX-Long: {}\r\n\r\n",
        "x".repeat(300)
    );
    let (begin, end) = long.split_at(300);
    bench.feed(1, begin.as_bytes());
    let answer = || rtsp_runtime::v2::DescribeAnswer::new("text/plain", "x").unwrap();
    bench.server.respond(question, answer(), bench.now).unwrap();
    bench.feed(1, end.as_bytes());
    assert_eq!(bench.events().len(), 1, "the second question");
    bench.feed(1, YES.as_bytes());
    assert_eq!(answered(&bench.events()), [(sent, 200)]);
}

/// Byte by byte, with a body that looks like an answer and one that is cut off, and a reader in front of
/// the queue that moves on in between.
#[test]
fn the_search_for_answers_keeps_its_place() {
    let bounds = limits().with_max_queued_requests(1);
    let config = ServerConfig::new(bounds, Rtsp2ServerTimings::rfc7826()).unwrap();
    let mut bench = Bench::new(counted(config));
    bench.accept(1);
    let (session, _) = bench.playing(1, 1);
    let fake = "RTSP/2.0 200 OK\r\nCSeq: 0\r\n\r\n";
    let describe = |cseq: u32| {
        format!(
            "DESCRIBE {MOVIE} RTSP/2.0\r\nCSeq: {cseq}\r\nContent-Length: {}\r\n\r\n{fake}",
            fake.len()
        )
    };
    let now = bench.now;
    let sent = bench.server.notify(session, &ended(&[0]), now).unwrap();
    bench.asked_one(1);
    let input = [&describe(1), &describe(2), &describe(3), fake, &describe(4)];
    let input: String = input.into_iter().map(|part: &str| part).collect();
    let place = input.rfind(&describe(4)).unwrap();
    let mut open = Vec::new();
    for (at, byte) in input.bytes().enumerate() {
        bench.feed(1, &[byte]);
        for event in bench.events() {
            match &event {
                ServerEvent::Answered { request, .. } => {
                    assert_eq!((*request, at + 1), (sent, place), "as soon as it is whole");
                }
                other => open.push(ticket(other).expect("a question")),
            }
        }
        // The host answers the first question in the middle of the third request.
        if at == describe(1).len() * 2 + 40 {
            let answer = rtsp_runtime::v2::DescribeAnswer::new("text/plain", "x").unwrap();
            bench.server.respond(open.remove(0), answer, now).unwrap();
        }
    }
    bench.serve();
    for question in open {
        let answer = rtsp_runtime::v2::DescribeAnswer::new("text/plain", "x").unwrap();
        bench.server.respond(question, answer, now).unwrap();
        bench.serve();
    }
    let got: Vec<_> = bench.responses(1).iter().map(|got| got.cseq()).collect();
    assert_eq!(got, [1, 2, 3, 4]);
}

/// While the server has asked the host to stop reading no answer can come, and that time does not count,
/// for a request that was sent before and for one that was sent meanwhile.
#[test]
fn no_answer_is_late_that_could_not_be_read() {
    let engine = limits().engine;
    let transport = engine.transport.with_max_inbound_bytes(300);
    let bounds = limits()
        .with_max_queued_requests(1)
        .with_engine(engine.with_transport(transport));
    let timings = Rtsp2ServerTimings::rfc7826().with_response_limit(Duration::from_secs(3_600));
    let config = ServerConfig::new(bounds, timings).unwrap();
    let mut bench = Bench::new(counted(config));
    bench.accept(1);
    let (session, id) = bench.playing(1, 1);
    let ask = |bench: &mut Bench| {
        let now = bench.now;
        let sent = bench.server.notify(session, &ended(&[0]), now).unwrap();
        bench.drop_written();
        sent
    };
    let first = ask(&mut bench);
    bench.wait(Duration::from_secs(4));
    let set = request("SET_PARAMETER", MOVIE, 5, &id);
    bench.send(1, &format!("DESCRIBE {MOVIE} RTSP/2.0\nCSeq: 4"));
    (0..3).for_each(|_| bench.send(1, &set));
    let question = ticket(&bench.events()[0]).unwrap();
    bench.asked(1);
    assert!(bench.stopped.contains(&conn(1)));
    bench.wait(Duration::from_secs(100));
    let second = ask(&mut bench);
    bench.wait(Duration::from_secs(200));
    assert_eq!(bench.events(), []);
    let answer = rtsp_runtime::v2::DescribeAnswer::new("text/plain", "x").unwrap();
    bench.server.respond(question, answer, bench.now).unwrap();
    bench.asked(1);
    assert!(bench.stopped.is_empty());
    bench.wait(Duration::from_secs(6) - MOMENT);
    assert_eq!(bench.events(), []);
    bench.wait(MOMENT);
    assert_eq!(unanswered(&bench.events()), [(first, NoAnswer::TimedOut)]);
    bench.wait(Duration::from_secs(4) - MOMENT);
    assert_eq!(bench.events(), []);
    bench.wait(MOMENT);
    assert_eq!(unanswered(&bench.events()), [(second, NoAnswer::TimedOut)]);
}

/// A connection waits for the answers to its requests before it is idle.
#[test]
fn a_connection_that_owes_an_answer_is_not_idle() {
    let timings = Rtsp2ServerTimings::rfc7826().with_response_timeout(Duration::from_secs(30));
    let mut bench = Bench::new(counted(ServerConfig::new(limits(), timings).unwrap()));
    bench.accept(1);
    let (session, _) = bench.ready(1, 1);
    let sent = bench
        .server
        .terminate(session, &at_once(), bench.now)
        .unwrap();
    bench.asked_one(1);
    bench.wait(Duration::from_secs(30) - MOMENT);
    assert_eq!(bench.asked(1).0, []);
    assert!(bench.closed.is_empty());
    bench.wait(MOMENT);
    let events = bench.events();
    assert_eq!(unanswered(&events), [(sent, NoAnswer::TimedOut)]);
    assert_eq!(disconnects(&events), [ConnectionEnd::Idle]);
}

/// The identifier of a session is in no event, no error and no debug output.
#[test]
fn a_request_does_not_give_the_session_away() {
    let mut bench = with_clock();
    let (session, id) = bench.playing(1, 1);
    let now = bench.now;
    bench.server.notify(session, &ended(&[0]), now).unwrap();
    bench.server.terminate(session, &at_once(), now).unwrap();
    let error = bench
        .server
        .terminate(session, &at_once(), now)
        .unwrap_err();
    let actions: Vec<_> = core::iter::from_fn(|| bench.server.poll(bench.now)).collect();
    let events = bench.events();
    let shown = format!("{:?} {actions:?} {:?} {error:?}", bench.server, events);
    assert!(!shown.contains(&id), "{shown}");
}

/// The names of what a host may log.
#[test]
fn labels() {
    let methods = [
        ServerMethod::PlayNotify,
        ServerMethod::Redirect,
        ServerMethod::Teardown,
    ];
    assert_eq!(
        methods.map(|method| method.to_string()),
        ["PLAY_NOTIFY", "REDIRECT", "TEARDOWN"]
    );
    assert_eq!(NoAnswer::TimedOut.to_string(), "timed out");
    assert_eq!(NoAnswer::ConnectionEnded.to_string(), "connection ended");
    assert_eq!(SessionEnd::TimedOut.to_string(), "timed out");
}

/// `Range` in the format of the media that the client named: a request may use another one that it has
/// used itself.
#[test]
fn the_format_of_an_update_is_one_the_client_reads() {
    let mut bench = with_clock();
    let (session, _) = bench.playing(1, 1);
    assert_eq!(npt().formats(), [RangeFormat::Npt]);
    bench.server.notify(session, &updated(), bench.now).unwrap();
    let sent = bench.asked_one(1);
    let range = typed!(TimeRange, sent.header("Range").unwrap());
    assert_eq!(range, from_npt(7));
}
