//! What `v2::Client` answers a server that asks something (RFC 7826 §13), and PLAY_NOTIFY (§13.5).
//! REDIRECT and TEARDOWN have [`super::client_redirect`].

use core::time::Duration;

use broadcast_auth::Credentials;
use broadcast_core::damage::{DamageKind, DamagePolicy, Disposition};
use rtsp_runtime::StatusCode;
use rtsp_runtime::v2::{
    CSeq, ClientConfig, ClientError, ContentModification, Date, Decimal, Disconnect, Event,
    FeatureTag, Interval, MediaProperties, MediaRange, Notification, NotifyReason, NptTime,
    PlayRequest, RandomAccess, RequestId, RequestStatus, Retention, RtpInfo, Rtsp2Timings, Scale,
    Security, SessionKey, SessionState, SsrcInfo, Startup, StreamInfo, Supported, TimeRange,
    UtcTime,
};
use rtsp_types::Version;

use super::appendix::{Message, messages};
use super::host::{
    Host, SERVER, Written, answer, config, limits, request, setup_headers, track, uri,
};

pub const ID: &str = "abcdefgh";
pub const OTHER_ID: &str = "qrstuvwx";
const PLAYING: &str = "Session: abcdefgh\nRange: npt=0-\nSeek-Style: RAP";
const REQUEST: &str = "RTSP request from the server";
const PUBLIC: &str = "OPTIONS, PLAY_NOTIFY, REDIRECT, TEARDOWN";

pub fn play(host: &mut Host, session: SessionKey, id: &str) -> RequestId {
    let now = host.now;
    let play = host
        .client
        .play(session, &uri(SERVER), PlayRequest::new(), now)
        .unwrap();
    let cseq = host.sent_one().cseq();
    let headers = format!("Session: {id}\nRange: npt=0-\nSeek-Style: RAP");
    host.answer(cseq, 200, &headers);
    host.events();
    play
}

/// A session of `streams` streams that plays.
pub fn playing(streams: u8) -> (Host, SessionKey, RequestId) {
    let mut host = Host::connected();
    let session = host.ready(ID, streams);
    let play = play(&mut host, session, ID);
    (host, session, play)
}

pub fn damage(events: &[Event]) -> Vec<&'static str> {
    let reports = events.iter().filter_map(|event| match event {
        Event::Damage(damage) => Some(damage.what()),
        _ => None,
    });
    reports.collect()
}

/// The one notification among `events`.
fn notification(events: &[Event], session: SessionKey) -> &Notification {
    let mut news = events
        .iter()
        .filter(|e| !matches!(e, Event::Damage(_) | Event::Disconnected(_)));
    let told = match news.next() {
        Some(Event::Notified {
            session: told,
            notification,
            ..
        }) if *told == session => notification,
        other => panic!("{other:#?}"),
    };
    assert!(news.next().is_none(), "{events:#?}");
    told
}

// --- The examples of §13.5 ----------------------------------------------------------------------

const EXAMPLE_ID: &str = "CDtUJfDQXJWtJ7Iqua2xOi";
const EXAMPLE_URI: &str = "rtsp://example.com/fizzle/foo";
/// What the example of §13.5.1 calls the PLAY that is over.
const PLAY_CSEQ: u32 = 853;

/// A request of the RFC and its answer.
pub fn example(who: &str, from: &str, to: &str) -> Option<[Message; 2]> {
    let text = test_fixtures::spec_string("rtp/rtsp2/rfc7826-13-methods.md", who)?;
    let messages = messages(&text, from, to);
    Some(messages.try_into().ok().expect("a request and its answer"))
}

/// The client of the examples, in a session that plays, before the server sends `example`. The
/// answer is compared whole with the one the RFC prints.
pub fn exchange(id: &str, [sent, answered]: &[Message; 2]) -> (Host, SessionKey, RequestId) {
    let config = config(SERVER)
        .with_user_agent("PhonyClient/1.2")
        .unwrap()
        .with_first_cseq(CSeq::new(PLAY_CSEQ - 1).unwrap());
    let mut host = Host::new(config);
    host.connect(Security::Plain);
    let session = host.ready(id, 1);
    let play = play(&mut host, session, id);

    let reply = host.reply(sent.wire());
    assert_eq!(reply.status, 200);
    assert_eq!(Written::Reply(reply), Written::read(&answered.wire()));
    (host, session, play)
}

fn npt(seconds: u64, millis: u64) -> NptTime {
    NptTime::at(Duration::from_millis(seconds * 1000 + millis)).unwrap()
}

fn stream(url: &str, ssrc: SsrcInfo) -> StreamInfo {
    StreamInfo::new(&uri(url), ssrc).unwrap()
}

pub fn date(text: &str) -> Date {
    Date::new(text.parse().unwrap()).unwrap()
}

fn time_progressing() -> MediaProperties {
    let until = UtcTime::new("2008-04-15T15:39:19.36Z".parse().unwrap()).unwrap();
    MediaProperties::new(
        RandomAccess::Anywhere(Some(Decimal::new(5, 0).unwrap())),
        ContentModification::TimeProgressing,
        Retention::TimeLimited(until),
    )
}

#[test]
fn the_end_of_stream_of_13_5_1() {
    let who = "the_end_of_stream_of_13_5_1";
    let Some(example) = example(who, "13.5.1.  ", "13.5.2.  ") else {
        return;
    };
    let (mut host, session, play) = exchange(EXAMPLE_ID, &example);

    let events = host.events();
    assert_eq!(damage(&events), [""; 0]);
    let told = notification(&events, session);
    assert_eq!(told.reason(), &NotifyReason::EndOfStream);
    assert_eq!(told.uri(), Some(&uri(EXAMPLE_URI)));
    assert_eq!(told.date(), Some(date("2010-03-08T13:37:16Z")));
    let ended = RequestStatus::new(CSeq::new(PLAY_CSEQ).unwrap(), StatusCode::Ok, "OK").unwrap();
    assert_eq!(told.request_status(), Some(&ended));
    assert_eq!(told.request(), Some(play), "the PLAY as the host knows it");
    let end = TimeRange::Npt(Interval::Until(npt(145, 0)));
    assert_eq!(told.range(), Some(&end));
    let last = RtpInfo::new([
        stream(
            "rtsp://example.com/fizzle/foo/audio",
            SsrcInfo::new(0x0D12_F123, 14_783, 2_345_962_545),
        ),
        stream(
            "rtsp://example.com/fizzle/video",
            SsrcInfo::new(0x789D_AF12, 57_654, 2_792_482_193),
        ),
    ]);
    assert_eq!(told.rtp_info(), Some(&last));
    assert_eq!(told.scale(), None);
    assert_eq!(told.media_properties(), None);
    assert_eq!(told.media_range(), None);
    assert_eq!(host.client.state(session), Some(SessionState::Play));
}

#[test]
fn the_media_properties_update_of_13_5_2() {
    let who = "the_media_properties_update_of_13_5_2";
    let Some(example) = example(who, "13.5.2.  ", "13.5.3.  ") else {
        return;
    };
    let (mut host, session, _) = exchange(EXAMPLE_ID, &example);

    let events = host.events();
    // The RFC calls a Monday a Tuesday; the date is kept.
    assert_eq!(damage(&events), ["Date"]);
    let told = notification(&events, session);
    assert_eq!(told.reason(), &NotifyReason::MediaPropertiesUpdate);
    assert_eq!(told.uri(), Some(&uri(EXAMPLE_URI)));
    assert_eq!(told.date(), Some(date("2008-04-14T15:48:06Z")));
    assert_eq!(told.media_properties(), Some(&time_progressing()));
    let there = TimeRange::Npt(Interval::Between(npt(0, 0), npt(5841, 394)));
    assert_eq!(told.media_range(), Some(&MediaRange::new([there])));
    let rest = TimeRange::Npt(Interval::From(npt(4549, 873)));
    assert_eq!(told.range(), Some(&rest));
    assert_eq!(told.request_status(), None);
    assert_eq!(told.request(), None);
    assert_eq!(told.rtp_info(), None);
    assert_eq!(told.scale(), None);
}

#[test]
fn the_scale_change_of_13_5_3() {
    let who = "the_scale_change_of_13_5_3";
    let Some(example) = example(who, "13.5.3.  ", "13.6.  ") else {
        return;
    };
    let (mut host, session, _) = exchange(EXAMPLE_ID, &example);

    let events = host.events();
    assert_eq!(damage(&events), ["Date"]);
    let told = notification(&events, session);
    assert_eq!(told.reason(), &NotifyReason::ScaleChange);
    assert_eq!(told.uri(), Some(&uri(EXAMPLE_URI)));
    assert_eq!(told.date(), Some(date("2008-04-14T15:48:06Z")));
    assert_eq!(told.media_properties(), Some(&time_progressing()));
    let there = TimeRange::Npt(Interval::Between(npt(0, 0), npt(5841, 394)));
    assert_eq!(told.media_range(), Some(&MediaRange::new([there])));
    let rest = TimeRange::Npt(Interval::From(npt(5841, 394)));
    assert_eq!(told.range(), Some(&rest));
    let normal = Scale::forward(Decimal::new(1, 0).unwrap()).unwrap();
    assert_eq!(told.scale(), Some(normal));
    let first = RtpInfo::new([
        stream(
            "rtsp://example.com/fizzle/foo/audio",
            SsrcInfo::from_rtptime(0x0D12_F123, 2_345_962_545),
        ),
        stream(
            "rtsp://example.com/fizzle/foo/videotrack",
            SsrcInfo::new(0x789D_AF12, 57_654, 2_792_482_193),
        ),
    ]);
    assert_eq!(told.rtp_info(), Some(&first));
    assert_eq!(told.request_status(), None);
}

// --- PLAY_NOTIFY --------------------------------------------------------------------------------

/// Every header of every reason is optional to the client: what is missing is said, and the
/// notification is told all the same.
#[test]
fn a_notification_without_its_headers_is_told_with_reports() {
    let cases: [(&str, &[&str]); 6] = [
        ("end-of-stream", &["Request-Status", "Range", "RTP-Info"]),
        (
            "media-properties-update",
            &["Date", "Media-Properties", "Media-Range", "Range"],
        ),
        ("scale-change", &["Date", "Range", "Scale", "RTP-Info"]),
        (
            "end-of-stream\nRequest-Status: cseq=1 status=200 reason=\"OK\"\nRange: npt=-9\n\
             RTP-Info: url=\"a\" ssrc=00000001:seq=1",
            &[],
        ),
        (
            "END-OF-STREAM\nRequest-Status: what\nRange: npt=-9\nRTP-Info: url=x;seq=1",
            &["Request-Status", "RTP-Info"],
        ),
        (
            "scale-change\nDate: Fri, 20 Dec 2013 10:20:32 GMT\nRange: npt=9-\nScale: 1.0\n\
             RTP-Info: url=\"a\" ssrc=00000001:rtptime=1",
            &[],
        ),
    ];
    for (headers, reported) in cases {
        let (mut host, session, _) = playing(1);
        let headers = format!("CSeq: 1\nSession: {ID}\nNotify-Reason: {headers}");
        let reply = host.reply(request("PLAY_NOTIFY", SERVER, &headers));
        assert_eq!(reply.status, 200, "{headers}");
        assert_eq!(reply.header("Session"), Some(ID));
        let events = host.events();
        notification(&events, session);
        assert_eq!(damage(&events), reported, "{headers}");
        assert_eq!(host.client.state(session), Some(SessionState::Play));
    }
}

fn end_of_stream(cseq: u32) -> Vec<u8> {
    let headers = format!(
        "CSeq: 9\nSession: {ID}\nNotify-Reason: end-of-stream\nRange: npt=-9\n\
         Request-Status: cseq={cseq} status=200 reason=\"OK\"\nRTP-Info: url=\"\" ssrc=00000001:seq=1"
    );
    request("PLAY_NOTIFY", SERVER, &headers)
}

fn about(host: &mut Host, session: SessionKey, cseq: u32) -> Option<RequestId> {
    assert_eq!(host.reply(end_of_stream(cseq)).status, 200);
    let events = host.events();
    let told = notification(&events, session);
    assert_eq!(told.request_status().unwrap().cseq().get(), cseq);
    told.request()
}

/// The identifier is what counts of the header.
#[test]
fn a_session_header_with_a_broken_parameter_still_names_the_session() {
    let (mut host, session, _) = playing(1);
    let headers = format!("CSeq: 1\nSession: {ID};timeout=soon\nNotify-Reason: end-of-stream");
    let reply = host.reply(request("PLAY_NOTIFY", SERVER, &headers));
    assert_eq!((reply.status, reply.header("Session")), (200, Some(ID)));
    let events = host.events();
    notification(&events, session);
    assert_eq!(damage(&events)[0], "Session");
}

/// The host has no other way to know a request by its `CSeq`, which a 401 changes.
#[test]
fn an_end_of_stream_names_the_play_that_ended() {
    let mut host = Host::new(config(SERVER));
    host.client.set_credentials(Credentials::new("u", "p"));
    host.connect(Security::Plain);
    let session = host.ready(ID, 1);

    let first = play(&mut host, session, ID);
    assert_eq!(about(&mut host, session, 1), Some(first));
    assert_eq!(about(&mut host, session, 0), None, "that was the SETUP");

    let now = host.now;
    host.client.pause(session, &uri(SERVER), now).unwrap();
    let cseq = host.sent_one().cseq();
    host.answer(cseq, 200, &format!("Session: {ID}\nRange: npt=3-"));
    host.events();
    assert_eq!(about(&mut host, session, cseq), None, "that was a PAUSE");
    assert_eq!(about(&mut host, session, 1), Some(first));

    let second = host
        .client
        .play(session, &uri(SERVER), PlayRequest::new(), now)
        .unwrap();
    let challenged = host.sent_one().cseq();
    let digest = "WWW-Authenticate: Digest realm=\"r\", nonce=\"n\"";
    host.answer(challenged, 401, digest);
    let again = host.sent_one().cseq();
    assert_eq!(about(&mut host, session, 1), Some(first), "it still plays");
    host.answer(again, 200, PLAYING);
    host.events();
    assert_eq!(about(&mut host, session, again), Some(second));
    assert_eq!(about(&mut host, session, challenged), None);
    assert_eq!(about(&mut host, session, 1), None, "replaced");

    // One that fails replaces nothing.
    host.client
        .play(session, &uri(SERVER), PlayRequest::new(), now)
        .unwrap();
    let failed = host.sent_one().cseq();
    host.answer(failed, 457, &format!("Session: {ID}"));
    host.events();
    assert_eq!(about(&mut host, session, failed), None);
    assert_eq!(about(&mut host, session, again), Some(second));
}

#[test]
fn a_notification_is_about_the_session_it_names_and_the_uri_it_gives() {
    let (mut host, first, _) = playing(2);
    let second = host.client.open(Startup::Sequential).unwrap();
    host.setup(second, 4);
    let cseq = host.sent_one().cseq();
    host.answer(cseq, 200, &setup_headers(OTHER_ID, 8));
    let theirs = play(&mut host, second, OTHER_ID);
    for (id, session, target) in [
        (ID, first, track(1)),
        (OTHER_ID, second, uri(SERVER)),
        (ID, first, uri(SERVER)),
    ] {
        let headers = format!(
            "CSeq: 9\nSession: {id}\nNotify-Reason: end-of-stream\n\
             Request-Status: cseq=4 status=500 reason=\"Media data unavailable\""
        );
        host.reply(request("PLAY_NOTIFY", target.as_str(), &headers));
        let events = host.events();
        let told = notification(&events, session);
        assert_eq!(told.uri(), Some(&target));
        let status = told.request_status().unwrap();
        assert_eq!(status.status(), StatusCode::InternalServerError);
        let is_theirs = session == second;
        assert_eq!(told.request(), is_theirs.then_some(theirs));
    }
}

// --- What is refused ----------------------------------------------------------------------------

/// `(request, status, the headers of the answer besides User-Agent and CSeq)`.
type Refusal = (Vec<u8>, u16, Vec<(&'static str, String)>);

fn refusals() -> Vec<Refusal> {
    let cseq = |more: &str| format!("CSeq: 7\n{more}");
    let known = format!("CSeq: 7\nSession: {ID}\n");
    let session = || ("Session", ID.to_owned());
    let public = || ("Public", PUBLIC.to_owned());
    let mut refusals = Vec::new();
    let mut add =
        |method: &str, uri: &str, headers: &str, status, more: &[(&'static str, String)]| {
            refusals.push((request(method, uri, headers), status, more.to_vec()));
        };

    // 501 carries `Public` (§18 Figures 3 and 5), whatever else is wrong.
    for method in [
        "SET_PARAMETER",
        "GET_PARAMETER",
        "PLAY",
        "options",
        "Play_Notify",
        "ANNOUNCE",
    ] {
        add(method, SERVER, &known, 501, &[public(), session()]);
        add(method, SERVER, &cseq(""), 501, &[public()]);
        add(method, SERVER, &cseq("Require: x"), 501, &[public()]);
    }
    // 551 names what is missing (§18.43), before the session is looked at.
    for method in ["OPTIONS", "PLAY_NOTIFY", "REDIRECT", "TEARDOWN"] {
        let missing = ("Unsupported", "play.scale, x-new".to_owned());
        let headers = format!("{known}Require: play.scale, x-new");
        add(method, SERVER, &headers, 551, &[missing, session()]);
        let broken = format!("{known}Require: play.scale, x y");
        add(method, SERVER, &broken, 400, &[session()]);
        add(
            method,
            SERVER,
            &format!("{known}Require:"),
            400,
            &[session()],
        );
    }
    for method in ["OPTIONS", "TEARDOWN"] {
        let missing = ("Unsupported", "x-new".to_owned());
        add(
            method,
            "*",
            &cseq("Require: x-new"),
            551,
            core::slice::from_ref(&missing),
        );
        let unknown = ("Session", OTHER_ID.to_owned());
        let headers = cseq(&format!("Session: {OTHER_ID}\nRequire: x-new"));
        add(method, SERVER, &headers, 551, &[missing, unknown]);
    }
    // 454: §17.4.18 has it for an identifier that is missing, invalid or out of date.
    for method in ["OPTIONS", "PLAY_NOTIFY", "REDIRECT", "TEARDOWN"] {
        for session in [
            "Session: ABCDEFGH",
            "Session: qrstuvwx;timeout=9",
            "Session:",
            "Session: a b",
        ] {
            for uri in [SERVER, "*"] {
                add(method, uri, &cseq(session), 454, &[]);
            }
        }
    }
    let notify = "Notify-Reason: end-of-stream";
    add("PLAY_NOTIFY", SERVER, &cseq(notify), 454, &[]);
    add("PLAY_NOTIFY", "*", &cseq(notify), 454, &[]);
    add(
        "TEARDOWN",
        SERVER,
        &cseq("Terminate-Reason: Server-Admin"),
        454,
        &[],
    );
    // PLAY_NOTIFY without a reason cannot be understood; with an unknown one it can.
    add("PLAY_NOTIFY", SERVER, &known, 400, &[session()]);
    add(
        "PLAY_NOTIFY",
        SERVER,
        &format!("{known}Notify-Reason:"),
        400,
        &[session()],
    );
    add(
        "PLAY_NOTIFY",
        SERVER,
        &format!("{known}Notify-Reason: a b"),
        400,
        &[session()],
    );
    add(
        "PLAY_NOTIFY",
        SERVER,
        &format!("{known}Notify-Reason: end-of-days"),
        465,
        &[session()],
    );
    // §13.7.2 has a session ended as a whole.
    let one = track(1);
    let reason = format!("{known}Terminate-Reason: Server-Admin");
    add("TEARDOWN", one.as_str(), &reason, 460, &[session()]);
    refusals
}

/// Each is answered as the RFC says and changes nothing.
#[test]
fn what_the_client_refuses() {
    let (mut host, session, _) = playing(2);
    let deadline = host.client.next_deadline();
    for (wire, status, headers) in refusals() {
        let text = String::from_utf8_lossy(&wire).into_owned();
        let reply = host.reply(&wire);
        assert_eq!(
            (reply.version, reply.status),
            (Version::V2_0, status),
            "{text}"
        );
        assert_eq!(reply.body, "");
        let mut got = reply.headers.clone();
        assert_eq!(got.remove("CSeq").as_deref(), Some("7"), "{text}");
        assert!(got.remove("User-Agent").is_some());
        let wanted = headers
            .into_iter()
            .map(|(name, value)| (name.to_owned(), value));
        assert_eq!(got, wanted.collect(), "{text}");
        let events = host.events();
        assert_eq!(damage(&events).last(), Some(&REQUEST), "{text}");
        assert_eq!(events.len(), damage(&events).len(), "{text}: {events:#?}");
        assert_eq!(
            host.client.state(session),
            Some(SessionState::Play),
            "{text}"
        );
        assert_eq!(host.client.streams(session).len(), 2);
        assert_eq!(host.client.next_deadline(), deadline, "{text}");
    }
}

/// §17.4.1: the answer has no `CSeq` either.
#[test]
fn a_request_without_a_cseq_is_answered_400_without_one() {
    for (method, headers) in [
        ("OPTIONS", ""),
        ("OPTIONS", "CSeq:"),
        ("OPTIONS", "CSeq: seven"),
        ("OPTIONS", "CSeq: 1234567890"),
        ("SET_PARAMETER", ""),
        ("TEARDOWN", "Terminate-Reason: Server-Admin"),
        ("REDIRECT", "Location: rtsp://b.example.com"),
    ] {
        let (mut host, session, _) = playing(1);
        let reply = host.reply(request(method, "*", headers));
        assert_eq!(reply.status, 400, "{method} {headers}");
        assert_eq!(reply.header("CSeq"), None);
        assert_eq!(reply.header("Public"), None);
        assert_eq!(damage(&host.events()), [REQUEST]);
        assert_eq!(host.client.state(session), Some(SessionState::Play));
    }
}

/// App. H: a request in 1.0 gets no answer in 2.0.
#[test]
fn a_request_in_rtsp_1_0_is_answered_505_in_1_0() {
    let (mut host, session, _) = playing(1);
    let wire = format!("TEARDOWN {SERVER} RTSP/1.0\r\nCSeq: 3\r\nSession: {ID}\r\n\r\n");
    let reply = host.reply(wire);
    assert_eq!((reply.version, reply.status), (Version::V1_0, 505));
    assert_eq!(reply.header("CSeq"), Some("3"));
    assert_eq!(reply.header("Content-Type"), Some("text/plain"));
    assert!(reply.body.contains("RTSP/2.0"), "{}", reply.body);
    let length = reply.body.len().to_string();
    assert_eq!(reply.header("Content-Length"), Some(length.as_str()));
    assert_eq!(damage(&host.events()), [REQUEST]);
    assert_eq!(host.client.state(session), Some(SessionState::Play));

    let reply = host.reply("OPTIONS * RTSP/1.0\r\n\r\n");
    assert_eq!((reply.version, reply.status), (Version::V1_0, 400));
}

// --- What every answer has ----------------------------------------------------------------------

fn supporting(tags: impl IntoIterator<Item = FeatureTag>) -> ClientConfig {
    config(SERVER).with_supported(Supported::new(tags).unwrap())
}

#[test]
fn options_is_answered_with_the_methods_of_the_client() {
    let (mut host, _, _) = playing(1);
    for uri in ["*", SERVER, "rtsp://example.com"] {
        let reply = host.reply(request("OPTIONS", uri, "CSeq: 0"));
        assert_eq!(reply.status, 200);
        assert_eq!(reply.header("Public"), Some(PUBLIC));
        assert_eq!(reply.headers.len(), 3, "{reply:#?}");
        assert!(host.events().is_empty(), "nothing for the host to do");
    }
    let reply = host.reply(request(
        "OPTIONS",
        SERVER,
        &format!("CSeq: 0\nSession: {ID}"),
    ));
    assert_eq!((reply.status, reply.header("Session")), (200, Some(ID)));
}

#[test]
fn an_answer_repeats_what_the_rfc_wants_repeated() {
    let ask = "CSeq: 0\nSupported: x-theirs\nProxy-Supported: b ,  a\nTimestamp: 3.50";
    let mut host = Host::new(supporting([FeatureTag::PlayScale, FeatureTag::PlayBasic]));
    host.connect(Security::Plain);
    // §18.51 has `Supported` in refusals too.
    for (method, status) in [("OPTIONS", 200), ("SETUP", 501), ("PLAY_NOTIFY", 454)] {
        let reply = host.reply(request(method, "*", ask));
        assert_eq!(reply.status, status);
        assert_eq!(reply.header("Supported"), Some("play.scale, play.basic"));
        assert_eq!(reply.header("Proxy-Supported"), Some("b, a"));
        assert_eq!(reply.header("Timestamp"), Some("3.50"));
    }
    let reply = host.reply(request(
        "OPTIONS",
        "*",
        "CSeq: 0\nTimestamp: soon\nProxy-Supported: a b",
    ));
    for name in ["Supported", "Timestamp", "Proxy-Supported"] {
        assert_eq!(reply.header(name), None);
    }

    // A client whose host announces nothing says that it supports nothing.
    let mut host = Host::connected();
    let reply = host.reply(request("OPTIONS", "*", ask));
    assert_eq!(reply.header("Supported").map(str::trim), Some(""));
}

#[test]
fn a_required_feature_the_host_has_is_met() {
    let mut host = Host::new(supporting([FeatureTag::PlayScale, FeatureTag::PlayBasic]));
    host.connect(Security::Plain);
    let ask = |require: &str| request("OPTIONS", "*", &format!("CSeq: 0\nRequire: {require}"));
    assert_eq!(host.reply(ask("play.basic")).status, 200);
    assert_eq!(host.reply(ask("play.basic, play.scale")).status, 200);
    let reply = host.reply(ask("play.basic, play.speed, play.scale"));
    assert_eq!(reply.status, 551);
    assert_eq!(reply.header("Unsupported"), Some("play.speed"));
    // For proxies only (§18.37).
    let reply = host.reply(request("OPTIONS", "*", "CSeq: 0\nProxy-Require: x"));
    assert_eq!(reply.status, 200);
}

#[test]
fn a_date_once_the_host_has_a_clock() {
    let mut host = Host::connected();
    let options = request("OPTIONS", "*", "CSeq: 0");
    assert_eq!(host.reply(&options).header("Date"), None);

    let noon = "2026-12-24T12:00:00.9Z".parse().unwrap();
    host.client.set_wall_clock(noon, host.now);
    let at_noon = Some("Thu, 24 Dec 2026 12:00:00 +0000");
    assert_eq!(host.reply(&options).header("Date"), at_noon);
    host.wait(Duration::from_millis(90_100));
    let later = Some("Thu, 24 Dec 2026 12:01:31 +0000");
    assert_eq!(host.reply(&options).header("Date"), later);
    host.client.options(None, &uri(SERVER), host.now).unwrap();
    assert_eq!(host.sent_one().header("Date"), later, "a request too");
}

// --- Between the answers ------------------------------------------------------------------------

/// The answers to SETUP, SETUP, PLAY, with a request of the server in each place, and all of them.
#[test]
fn a_request_in_any_place_among_pipelined_answers_disturbs_neither() {
    let run = |places: &[usize], cseq: u32| {
        let mut host = Host::connected();
        let session = host.client.open(Startup::Pipelined).unwrap();
        host.setup(session, 0);
        host.setup(session, 1);
        host.client
            .play(session, &uri(SERVER), PlayRequest::new(), host.now)
            .unwrap();
        let sent = host.sent();
        let answers = [
            setup_headers(ID, 0),
            setup_headers(ID, 2),
            PLAYING.to_owned(),
        ];
        let mut wire = Vec::new();
        let asked = |place| {
            if places.contains(&place) {
                request("OPTIONS", "*", &format!("CSeq: {cseq}"))
            } else {
                Vec::new()
            }
        };
        for (place, (sent, headers)) in sent.iter().zip(&answers).enumerate() {
            wire.extend(asked(place));
            wire.extend(answer(sent.cseq(), 200, headers));
        }
        wire.extend(asked(answers.len()));
        host.receive(wire);
        let written = host.written();
        assert_eq!(written.len(), places.len());
        for reply in written {
            let Written::Reply(reply) = reply else {
                panic!("{reply:?}")
            };
            assert_eq!(reply.status, 200);
            assert_eq!(reply.header("CSeq"), Some(cseq.to_string().as_str()));
        }
        assert_eq!(host.client.state(session), Some(SessionState::Play));
        let events: Vec<String> = host
            .events()
            .iter()
            .map(|event| format!("{event:?}"))
            .collect();
        (events, host.client.next_deadline())
    };
    let quiet = run(&[], 0);
    // The server counts for itself (§18.20), so its numbers may be those of the client.
    for cseq in [0, 1, 2, 3, 700] {
        for places in [&[0][..], &[1], &[2], &[3], &[0, 1, 2, 3]] {
            assert_eq!(run(places, cseq), quiet, "at {places:?} with {cseq}");
        }
    }
}

/// `max_pending_requests` is about the client's own.
#[test]
fn a_client_with_all_its_requests_unanswered_still_answers() {
    let transport = limits().transport.with_max_pending_requests(2);
    let limits = limits().with_transport(transport);
    let config = ClientConfig::new(&uri(SERVER), limits, Rtsp2Timings::rfc7826()).unwrap();
    let mut host = Host::new(config);
    host.connect(Security::Plain);
    for _ in 0..2 {
        host.client.options(None, &uri(SERVER), host.now).unwrap();
    }
    host.written();
    assert!(host.client.options(None, &uri(SERVER), host.now).is_err());
    for cseq in 0..5 {
        let reply = host.reply(request("OPTIONS", "*", &format!("CSeq: {cseq}")));
        assert_eq!(reply.status, 200);
    }
    // And the answers take no place either.
    host.answer(0, 200, "Public: OPTIONS");
    host.client.options(None, &uri(SERVER), host.now).unwrap();
}

/// A number that comes again is another request to a client that cannot tell (§10.1 forbids
/// repeating one), and does no harm.
#[test]
fn a_repeated_request_is_answered_again() {
    let (mut host, session, play) = playing(1);
    for _ in 0..3 {
        assert_eq!(about(&mut host, session, 1), Some(play));
    }
}

const PER: usize = 3;
/// One session, and the share for requests of none.
const MOST: usize = 2 * PER;

fn with_few_answers() -> Host {
    let limits = limits().with_max_unwritten_answers_per_session(PER);
    let config = ClientConfig::new(&uri(SERVER), limits, Rtsp2Timings::rfc7826()).unwrap();
    let mut host = Host::new(config);
    host.connect(Security::Plain);
    host
}

#[test]
fn a_flood_of_requests_ends_the_connection_and_keeps_the_sessions() {
    let mut host = with_few_answers();
    let session = host.ready(ID, 1);
    let options = request("OPTIONS", "*", "CSeq: 0");

    // As many as the caller allows, any number of times: what is polled does not count.
    for _ in 0..100 {
        host.receive(options.repeat(MOST));
        assert_eq!(host.written().len(), MOST);
    }
    // Nor what the client asks and sends itself.
    for _ in 0..MOST {
        host.client.options(None, &uri(SERVER), host.now).unwrap();
        host.client.send_frame(1, b"rtcp").unwrap();
    }
    host.receive(options.repeat(MOST - 1));
    host.client.poll(host.now).unwrap();
    host.receive(&options);
    assert!(host.events().is_empty());

    let wire = [options.repeat(3), answer(99, 200, "")].concat();
    host.receive(wire);
    assert!(!host.client.is_connected());
    assert_eq!(
        host.actions().len(),
        2 * MOST - 1 + MOST,
        "no close before the events are read"
    );
    let events = host.events();
    let [lost @ .., Event::Disconnected(why)] = &events[..] else {
        panic!("{events:#?}");
    };
    assert!(matches!(why, Disconnect::Limit(limit) if limit.what == "unwritten answers"));
    assert_eq!(lost.len(), MOST, "the OPTIONS of the client: {lost:#?}");
    assert_eq!(host.written(), [Written::Close]);
    assert_eq!(host.client.state(session), Some(SessionState::Ready));

    host.connect(Security::Plain);
    assert_eq!(host.sent_one().method, "SET_PARAMETER");
    host.receive(options.repeat(MOST));
    assert_eq!(host.written().len(), MOST);
}

/// A server ends every session by its own TEARDOWN, all of them in one read. Each answer takes a session
/// with it, and the room for those that are written already stays.
#[test]
fn every_session_can_be_ended_in_one_read() {
    const SESSIONS: usize = 40;
    let limits = limits()
        .with_max_sessions(SESSIONS)
        .with_max_unwritten_answers_per_session(1);
    let config = ClientConfig::new(&uri(SERVER), limits, Rtsp2Timings::rfc7826()).unwrap();
    let mut host = Host::new(config);
    host.connect(Security::Plain);
    let ids: Vec<_> = (0..SESSIONS).map(|n| format!("session-{n}")).collect();
    for id in &ids {
        host.ready(id, 1);
    }
    let teardown = |id: &String| {
        let headers = format!("CSeq: 0\nSession: {id}\nTerminate-Reason: Server-Admin");
        request("TEARDOWN", SERVER, &headers)
    };
    host.receive(ids.iter().map(teardown).collect::<Vec<_>>().concat());
    assert!(host.client.is_connected());
    assert_eq!(host.client.sessions().count(), 0);
    // It is no more than there was before.
    let options = request("OPTIONS", "*", "CSeq: 0");
    host.receive(&options);
    assert!(host.client.is_connected());
    host.receive(&options);
    assert!(!host.client.is_connected());
    // And once all is polled, no more than the sessions there are.
    host.events();
    assert_eq!(host.written().len(), SESSIONS + 1 + 1);
    host.connect(Security::Plain);
    host.receive(&options);
    assert!(host.client.is_connected());
    host.receive(&options);
    assert!(!host.client.is_connected());
}

/// What was not written to the last connection does not count on the next.
#[test]
fn a_new_connection_starts_with_no_answer_waiting() {
    let mut host = with_few_answers();
    let options = request("OPTIONS", "*", "CSeq: 0");
    for _ in 0..3 {
        host.receive(options.repeat(PER));
        assert!(host.client.is_connected());
        host.client.on_closed(host.now);
        host.connect(Security::Plain);
    }
    assert_eq!(host.written(), []);
}

/// §10.2: ten for each session; the cap follows the sessions, and a server that fills it with
/// requests of none is stopped at one share.
#[test]
fn the_presets_allow_what_the_rfc_calls_reasonable() {
    use broadcast_core::Profile;
    for profile in [
        Profile::Embedded,
        Profile::Device,
        Profile::Server,
        Profile::Headend,
    ] {
        let limits = rtsp_runtime::v2::Rtsp2Limits::for_profile(profile);
        assert_eq!(limits.max_unwritten_answers_per_session, 10);
    }
}

#[test]
fn a_limit_of_no_answers_is_refused() {
    let limits = limits().with_max_unwritten_answers_per_session(0);
    let config = ClientConfig::new(&uri(SERVER), limits, Rtsp2Timings::rfc7826());
    assert!(matches!(config, Err(ClientError::Engine(_))));
}

/// §18.12: "close" in a request ends the connection after the answer.
#[test]
fn a_request_that_announces_the_end_of_the_connection() {
    let (mut host, session, _) = playing(1);
    host.reply(request("OPTIONS", "*", "CSeq: 0\nConnection: keep-open"));
    assert!(host.events().is_empty());
    host.receive(request("OPTIONS", "*", "CSeq: 0\nConnection: close"));
    let written = host.written();
    assert!(matches!(&written[..], [Written::Reply(reply)] if reply.status == 200));
    assert!(matches!(
        host.events()[..],
        [Event::Disconnected(Disconnect::ServerCloses)]
    ));
    assert_eq!(host.written(), [Written::Close]);
    assert_eq!(host.client.state(session), Some(SessionState::Play));
}

/// The caller may want no damage at all. The server gets its answer and the host the news.
#[test]
fn a_report_that_ends_the_connection_comes_after_answer_and_news() {
    let policy = DamagePolicy::default().with_kind(DamageKind::MetadataSkipped, Disposition::Fail);
    let mut host = Host::new(config(SERVER).with_damage_policy(policy));
    host.connect(Security::Plain);
    let session = host.ready(ID, 1);
    play(&mut host, session, ID);
    let headers = format!("CSeq: 1\nSession: {ID}\nNotify-Reason: scale-change");
    host.receive(request("PLAY_NOTIFY", SERVER, &headers));
    assert!(!host.client.is_connected());
    assert!(matches!(&host.written()[..], [Written::Reply(reply)] if reply.status == 200));
    let events = host.events();
    notification(&events, session);
    assert!(matches!(
        events.last(),
        Some(Event::Disconnected(Disconnect::Damage(_)))
    ));
    assert_eq!(host.written(), [Written::Close]);
}

/// Raising `max_sessions` alone must not make a legal server look like a flood: 5 PLAY_NOTIFY for each
/// of 20 sessions in one read.
#[test]
fn the_cap_follows_the_sessions_there_are() {
    use broadcast_core::Profile;
    const SESSIONS: usize = 20;
    const NOTIFIES: usize = 5;
    let limits =
        rtsp_runtime::v2::Rtsp2Limits::for_profile(Profile::Device).with_max_sessions(SESSIONS);
    let config = ClientConfig::new(&uri(SERVER), limits, Rtsp2Timings::rfc7826()).unwrap();
    let mut host = Host::new(config);
    host.connect(Security::Plain);
    let ids: Vec<String> = (0..SESSIONS).map(|n| format!("s{n}abcdefgh")).collect();
    for id in &ids {
        host.ready(id, 1);
    }
    let notify = |id: &str| {
        let headers = format!("CSeq: 1\nSession: {id}\nNotify-Reason: end-of-stream");
        request("PLAY_NOTIFY", SERVER, &headers)
    };
    let wire: Vec<u8> = ids
        .iter()
        .flat_map(|id| notify(id).repeat(NOTIFIES))
        .collect();
    host.receive(wire);
    assert!(host.client.is_connected());
    assert_eq!(host.written().len(), SESSIONS * NOTIFIES);
}
