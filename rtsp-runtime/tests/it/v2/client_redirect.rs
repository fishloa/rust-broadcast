//! The end of sessions by the server: REDIRECT (RFC 7826 §13.10) and TEARDOWN (§13.7.2).

use core::time::Duration;

use broadcast_auth::Credentials;
use broadcast_core::stage::Instant;
use rtsp_runtime::v2::{
    ClientConfig, ClientError, Disconnect, Event, PlayRequest, Redirect, RedirectDue, Rtsp2Timings,
    Security, ServerTeardown, SessionEnd, SessionKey, SessionState, Startup, TerminateCause,
    TerminateReason, UtcTime,
};

use super::client_serve::{ID, OTHER_ID, damage, date, example, exchange, play, playing};
use super::host::{Host, SERVER, Written, config, limits, request, setup_headers, track, uri};

const ELSEWHERE: &str = "rtsp://other.example.net:8001/movie/";

/// 100 seconds before [`TIME`].
const DATE: &str = "Date: Tue, 13 Feb 1996 14:30:20 GMT";
const TIME: &str = "Terminate-Reason: Server-Admin;time=19960213T143200Z";
const TO_GO: Duration = Duration::from_secs(100);

fn news(host: &mut Host) -> Vec<Event> {
    host.news()
}

fn redirect(event: &Event) -> (Option<SessionKey>, &Redirect) {
    match event {
        Event::Redirected {
            session, redirect, ..
        } => (*session, redirect),
        other => panic!("{other:#?}"),
    }
}

fn teardown(event: &Event) -> (Option<SessionKey>, &ServerTeardown) {
    match event {
        Event::TornDownByServer {
            session, teardown, ..
        } => (*session, teardown),
        other => panic!("{other:#?}"),
    }
}

/// The sessions that ended, all for `reason` and with `location`.
fn ended(events: &[Event], reason: SessionEnd, location: Option<&str>) -> Vec<SessionKey> {
    let one = |event: &Event| match event {
        Event::SessionEnded {
            session,
            reason: told,
            location: to,
            ..
        } => {
            assert_eq!(*told, reason);
            assert_eq!(to.as_deref().map(|location| location.as_str()), location);
            *session
        }
        other => panic!("{other:#?}"),
    };
    events.iter().map(one).collect()
}

fn is_close(event: &Event, why: Disconnect) -> bool {
    matches!(event, Event::Disconnected(told)
        if core::mem::discriminant(told) == core::mem::discriminant(&why))
}

/// Another session on the same connection, with streams from `first` on.
fn another(host: &mut Host, id: &str, first: u8) -> SessionKey {
    let session = host.client.open(Startup::Sequential).unwrap();
    host.setup(session, first);
    let cseq = host.sent_one().cseq();
    host.answer(cseq, 200, &setup_headers(id, 2 * first));
    host.events();
    session
}

fn ask(method: &str, uri: &str, id: Option<&str>, more: &str) -> Vec<u8> {
    let session = id.map(|id| format!("Session: {id}\n")).unwrap_or_default();
    request(method, uri, &format!("CSeq: 7\n{session}{more}"))
}

fn after(host: &Host, time: Duration) -> Instant {
    host.now.checked_add(time).unwrap()
}

fn reach(host: &mut Host, at: Instant) {
    host.now = at;
    host.client.on_deadline(at);
    let next = host.client.next_deadline();
    assert!(
        next.is_none_or(|next| next > at),
        "{next:?} is due at {at:?}"
    );
}

// --- REDIRECT -----------------------------------------------------------------------------------

#[test]
fn the_redirect_of_13_10() {
    let Some(example) = example("the_redirect_of_13_10", "13.10.  ", "14.  ") else {
        return;
    };
    let (mut host, session, _) = exchange("uZ3ci0K+Ld-M", &example);

    let events = host.events();
    // 13 February 1996 was a Tuesday, not a Thursday. The date is kept.
    assert_eq!(damage(&events), ["Date"]);
    let [Event::Damage(_), redirected] = &events[..] else {
        panic!("{events:#?}")
    };
    let (told, redirected) = redirect(redirected);
    assert_eq!(told, Some(session));
    assert_eq!(
        redirected.uri(),
        Some(&uri("rtsp://example.com/fizzle/foo"))
    );
    let to = uri("rtsp://s2.example.com:8001/fizzle/foo");
    assert_eq!(redirected.location().map(|l| l.url()), Some(&to));
    let time = UtcTime::new("1996-02-13T14:32:05Z".parse().unwrap()).unwrap();
    let reason = TerminateReason::new(TerminateCause::ServerAdmin).with_time(time);
    assert_eq!(redirected.reason(), Some(&reason));
    assert_eq!(redirected.date(), Some(date("1996-02-13T14:30:43Z")));
    // 14:32:05 less 14:30:43.
    let due = after(&host, Duration::from_secs(82));
    assert_eq!(redirected.due(), RedirectDue::At(due));
    assert_eq!(host.client.state(session), Some(SessionState::Play));
}

/// With and without a time, a session, a location; for a stream and for the aggregate.
#[test]
fn every_kind_of_redirect() {
    let stream = track(1);
    for has_time in [false, true] {
        for has_session in [false, true] {
            for location in [None, Some(ELSEWHERE)] {
                for target in ["*", SERVER, stream.as_str()] {
                    one_redirect(has_time, has_session, location, target);
                }
            }
        }
    }
}

fn one_redirect(has_time: bool, has_session: bool, location: Option<&str>, target: &str) {
    let what = format!("{has_time} {has_session} {location:?} {target}");
    let (mut host, session, _) = playing(2);
    let other = another(&mut host, OTHER_ID, 5);
    let untouched = host.client.open(Startup::Sequential).unwrap();
    let mut headers = location
        .map(|to| format!("Location: {to}\n"))
        .unwrap_or_default();
    headers += &if has_time {
        format!("{DATE}\n{TIME}")
    } else {
        "Terminate-Reason: Server-Admin;user-msg=\"Moving\"".to_owned()
    };
    let id = has_session.then_some(ID);
    host.receive(ask("REDIRECT", target, id, &headers));
    let written = host.written();
    let [Written::Reply(reply)] = &written[..] else {
        panic!("{what}: {written:#?}")
    };
    assert_eq!(reply.status, 200, "{what}");
    assert_eq!(reply.header("Session"), id, "{what}");

    let events = host.events();
    // `Location` is only wanted for a session: a connection may simply have to go.
    let is_missing = has_session && location.is_none();
    let wanted: &[_] = if is_missing { &["Location"] } else { &[] };
    assert_eq!(damage(&events), wanted, "{what}");
    let events = &events[wanted.len()..];
    let (told, redirected) = redirect(&events[0]);
    assert_eq!(told, has_session.then_some(session));
    assert_eq!(
        redirected.location().map(|location| location.as_str()),
        location
    );
    let target = (target != "*").then_some(target);
    assert_eq!(redirected.uri().map(|location| location.as_str()), target);

    let concerned = if has_session {
        vec![session]
    } else {
        vec![session, other]
    };
    if has_time {
        assert_eq!(events.len(), 1, "{what}: {events:#?}");
        let due = after(&host, TO_GO);
        assert_eq!(redirected.due(), RedirectDue::At(due));
        assert!(host.client.is_connected());
        for session in &concerned {
            assert!(host.client.state(*session).is_some());
        }
        // The keep-alives go on until then.
        while let Some(next) = host.client.next_deadline().filter(|next| *next < due) {
            reach(&mut host, next);
            for sent in host.sent() {
                assert_eq!(sent.method, "SET_PARAMETER", "{what}");
                let id = sent.header("Session").unwrap().to_owned();
                host.answer(sent.cseq(), 200, &format!("Session: {id}"));
            }
            assert!(host.events().is_empty());
        }
        assert_eq!(host.client.next_deadline(), Some(due), "{what}");
        reach(&mut host, due);
        let told = host.events();
        assert_eq!(ended(&told, SessionEnd::Redirected, location), concerned);
        // It tells the server, which has not heard that the session is over.
        let sent = host.sent();
        let first: Vec<_> = sent.iter().map(|sent| sent.header("Session")).collect();
        let ids = [Some(ID), Some(OTHER_ID)];
        assert_eq!(first, ids[..concerned.len()], "{what}");
        assert_eq!((&*sent[0].method, &*sent[0].uri), ("TEARDOWN", SERVER));
        assert!(host.client.is_connected(), "an answer is still to come");
        for sent in &sent {
            host.answer(sent.cseq(), 200, "");
        }
    } else {
        assert_eq!(redirected.due(), RedirectDue::Immediately);
        let count = concerned.len();
        let told = ended(&events[1..=count], SessionEnd::Redirected, location);
        assert_eq!(told, concerned, "{what}");
        let rest = &events[1 + count..];
        assert_eq!(rest.len(), usize::from(!has_session), "{what}: {rest:#?}");
        assert!(rest.iter().all(|e| is_close(e, Disconnect::Redirected)));
    }
    assert_eq!(host.client.is_connected(), has_session, "{what}");
    assert_eq!(host.client.state(other).is_some(), has_session, "{what}");
    assert_eq!(host.client.state(session), None);
    assert_eq!(host.client.state(untouched), Some(SessionState::Init));
}

/// §13.10: the server's `time` and the server's `Date`, and no clock of ours.
#[test]
fn the_deadline_does_not_depend_on_our_time_of_day() {
    let clocks = [
        None,
        Some("1996-02-13T14:30:20Z"),
        Some("1996-02-13T15:30:20Z"),
        Some("1996-02-13T13:30:20Z"),
        Some("2026-12-24T00:00:00Z"),
    ];
    for clock in clocks {
        let (mut host, session, _) = playing(1);
        host.wait(Duration::from_millis(12_345));
        if let Some(utc) = clock {
            host.client.set_wall_clock(utc.parse().unwrap(), host.now);
        }
        host.reply(ask(
            "REDIRECT",
            SERVER,
            Some(ID),
            &format!("{DATE}\n{TIME}"),
        ));
        let due = after(&host, TO_GO);
        let events = news(&mut host);
        assert_eq!(
            redirect(&events[0]).1.due(),
            RedirectDue::At(due),
            "{clock:?}"
        );

        // Not a nanosecond before.
        host.now = Instant::from_nanos(due.as_nanos() - 1);
        host.client.on_deadline(host.now);
        host.written();
        assert!(host.client.state(session).is_some());
        reach(&mut host, due);
        assert_eq!(host.client.state(session), None);
    }
}

fn due(headers: &str) -> (Host, RedirectDue, Vec<&'static str>) {
    let (mut host, _, _) = playing(1);
    let location = format!("Location: {ELSEWHERE}\n{headers}");
    host.receive(ask("REDIRECT", SERVER, Some(ID), &location));
    let events = host.events();
    let reports = damage(&events);
    let due = redirect(&events[reports.len()]).1.due();
    (host, due, reports)
}

#[test]
fn the_time_a_redirect_takes_effect() {
    let at = |millis: u64| RedirectDue::At(Instant::from_millis(1_000 + millis));
    let leap = "Date: Sat, 31 Dec 2016 23:59:50 +0000";
    let cases = [
        (TIME, DATE, at(100_000)),
        (
            "Terminate-Reason: x-new;time=19960213T143020.250Z",
            DATE,
            at(250),
        ),
        ("Terminate-Reason: x-new;time=19960213T143020Z", DATE, at(0)),
        // The server is behind its own time.
        ("Terminate-Reason: x-new;time=19960213T143019Z", DATE, at(0)),
        // A leap second is a second.
        (
            "Terminate-Reason: x-new;time=20161231T235960Z",
            leap,
            at(10_000),
        ),
        (
            "Terminate-Reason: x-new;time=20170101T000000Z",
            "Date: Sat, 31 Dec 2016 23:59:60 +0000",
            at(0),
        ),
        // More than 500 years, which is more than the monotonic clock counts.
        (
            "Terminate-Reason: x-new;time=99991231T235959Z",
            DATE,
            RedirectDue::Never,
        ),
        // The largest it does count.
        ("Terminate-Reason: x-new;time=25000101T000000Z", DATE, {
            at(15_901_003_780_000)
        }),
        (
            "Terminate-Reason: Server-Admin",
            DATE,
            RedirectDue::Immediately,
        ),
    ];
    for (reason, date, wanted) in cases {
        let (host, due, reports) = due(&format!("{date}\n{reason}"));
        assert_eq!((due, reports), (wanted, vec![]), "{reason} {date}");
        assert_eq!(
            host.client.is_connected(),
            due != RedirectDue::Immediately,
            "{reason}"
        );
    }
    // Nobody can tell when.
    for (headers, wanted) in [
        (TIME.to_owned(), &["time"][..]),
        (format!("Date: yesterday\n{TIME}"), &["Date", "time"]),
        (
            format!("{DATE}\nTerminate-Reason: Server-Admin;time=soon"),
            &["Terminate-Reason"],
        ),
        (
            format!("{DATE}\nTerminate-Reason: a b"),
            &["Terminate-Reason"],
        ),
        (DATE.to_owned(), &["Terminate-Reason"]),
    ] {
        let (host, due, reports) = due(&headers);
        assert_eq!(due, RedirectDue::Immediately, "{headers}");
        assert_eq!(reports, wanted, "{headers}");
        assert!(!host.client.is_connected());
    }
}

/// A redirection the clock cannot reach is none, and takes the place of the one before.
#[test]
fn the_last_redirect_counts() {
    let (mut host, session, _) = playing(1);
    let say = |host: &mut Host, time: &str, to: &str, id| {
        let more = format!("{DATE}\nLocation: {to}\nTerminate-Reason: Server-Admin;time={time}");
        assert_eq!(host.reply(ask("REDIRECT", "*", id, &more)).status, 200);
        host.events();
    };
    let start = host.now;
    let at = |seconds| start.checked_add(Duration::from_secs(seconds));
    let next = |host: &Host| host.client.next_deadline();
    let keep_alive = next(&host);
    assert_eq!(keep_alive, at(30));

    say(&mut host, "19960213T143030Z", "rtsp://a/", Some(ID));
    assert_eq!(next(&host), at(10));
    say(&mut host, "19960213T143040Z", "rtsp://b/", Some(ID));
    assert_eq!(next(&host), at(20));
    say(&mut host, "99991231T000000Z", "rtsp://c/", Some(ID));
    assert_eq!(next(&host), keep_alive);
    // One for the connection, earlier and later than that of the session.
    say(&mut host, "19960213T143035Z", "rtsp://d/", Some(ID));
    say(&mut host, "19960213T143045Z", "rtsp://e/", None);
    assert_eq!(next(&host), at(25));
    say(&mut host, "19960213T143025Z", "rtsp://f/", Some(ID));
    assert_eq!(next(&host), at(5));
    say(&mut host, "19960213T143032Z", "rtsp://g/", None);
    assert_eq!(next(&host), at(12));

    say(&mut host, "99991231T000000Z", "rtsp://h/", None);
    assert_eq!(next(&host), keep_alive);
    say(&mut host, "19960213T143032Z", "rtsp://g/", None);

    reach(&mut host, at(12).unwrap());
    let events = host.events();
    assert_eq!(
        ended(&events, SessionEnd::Redirected, Some("rtsp://g/")),
        [session]
    );
}

/// §18 has a URI with a comma or a semicolon in double quotes.
#[test]
fn a_location_in_quotes_and_one_that_is_none() {
    let cases = [
        (
            "\"rtsp://b.example.com/x;y,z\"",
            Some("rtsp://b.example.com/x;y,z"),
            &[][..],
        ),
        ("rtsp://b.example.com", Some("rtsp://b.example.com"), &[]),
        // Not absolute, so it names no server (§18.28).
        ("/moved", None, &["Location"]),
        ("rtsp://[::1", None, &["Location"]),
    ];
    for target in ["*", SERVER] {
        for (value, location, reported) in cases {
            let (mut host, _, _) = playing(1);
            let more = format!("Location: {value}\nTerminate-Reason: Server-Admin");
            host.reply(ask("REDIRECT", target, None, &more));
            let events = host.events();
            assert_eq!(damage(&events), reported, "{value}");
            let (_, redirected) = redirect(&events[reported.len()]);
            assert_eq!(
                redirected.location().map(|location| location.as_str()),
                location,
                "{value}"
            );
        }
    }
}

/// A relative reference is no `Location`, whatever it is relative to: it is reported, and the
/// event has none.
#[test]
fn a_relative_location_is_not_resolved() {
    for target in ["rtsp://example.com/a/b", "*"] {
        let (mut host, _, _) = playing(1);
        host.reply(ask(
            "REDIRECT",
            target,
            None,
            "Location: c\nTerminate-Reason: Server-Admin",
        ));
        let events = host.events();
        assert_eq!(damage(&events), ["Location"]);
        assert_eq!(redirect(&events[1]).1.location(), None);
    }
}

/// §13.10: with other sessions on the connection it stays, until the last is redirected.
#[test]
fn a_connection_ends_with_its_last_redirected_session() {
    let (mut host, first, _) = playing(1);
    let second = another(&mut host, OTHER_ID, 5);
    let now = "Terminate-Reason: Server-Admin\nLocation: rtsp://b/";
    host.reply(ask("REDIRECT", SERVER, Some(ID), now));
    let events = news(&mut host);
    assert_eq!(
        ended(&events[1..], SessionEnd::Redirected, Some("rtsp://b/")),
        [first]
    );
    assert!(host.client.is_connected());

    host.receive(ask("REDIRECT", SERVER, Some(OTHER_ID), now));
    let written = host.written();
    assert!(matches!(&written[..], [Written::Reply(reply)] if reply.status == 200));
    let events = news(&mut host);
    assert_eq!(
        ended(&events[1..2], SessionEnd::Redirected, Some("rtsp://b/")),
        [second]
    );
    assert!(is_close(&events[2], Disconnect::Redirected));
    assert_eq!(host.written(), [Written::Close]);
}

/// §10.3: no connection is closed while a request is unanswered.
#[test]
fn a_redirected_connection_waits_for_the_answers() {
    let (mut host, session, _) = playing(1);
    let now = host.now;
    let pause = host.client.pause(session, &uri(SERVER), now).unwrap();
    let cseq = host.sent_one().cseq();
    host.reply(ask(
        "REDIRECT",
        SERVER,
        Some(ID),
        "Terminate-Reason: Server-Admin",
    ));
    let events = news(&mut host);
    assert_eq!(events.len(), 2, "{events:#?}");
    assert!(host.client.is_connected());

    host.answer(cseq, 454, "");
    let events = news(&mut host);
    assert!(
        matches!(&events[..], [
            Event::Response { request, .. },
            Event::Disconnected(Disconnect::Redirected),
        ] if *request == pause),
        "{events:#?}"
    );
    assert_eq!(host.written(), [Written::Close]);
}

/// What the client had asked and what it was asked are apart: the requests of a connection that is
/// redirected as a whole are the host's to send elsewhere.
#[test]
fn a_redirected_connection_gives_its_requests_back() {
    let (mut host, session, _) = playing(1);
    let now = host.now;
    let pause = host.client.pause(session, &uri(SERVER), now).unwrap();
    let begun = host.client.open(Startup::Pipelined).unwrap();
    let setup = host.setup(begun, 6);
    host.sent();
    host.receive(ask("REDIRECT", "*", None, "Terminate-Reason: Server-Admin"));
    let events = news(&mut host);
    assert_eq!(
        ended(&events[1..2], SessionEnd::Redirected, None),
        [session]
    );
    let lost: Vec<_> = events[2..4]
        .iter()
        .map(|event| match event {
            Event::Lost { request, .. } => *request,
            other => panic!("{other:#?}"),
        })
        .collect();
    assert_eq!(lost, [pause, setup]);
    assert!(is_close(&events[4], Disconnect::Redirected));
    // The server has never named this one, so it begins anew, as with any end of a connection.
    assert_eq!(host.client.state(begun), Some(SessionState::Init));
}

/// The end of the service is no news of the connection: it holds when the host has another, or none.
#[test]
fn a_redirect_outlives_the_connection() {
    for of_the_session in [true, false] {
        for reconnects in [true, false] {
            let (mut host, session, _) = playing(1);
            let id = of_the_session.then_some(ID);
            let more = format!("{DATE}\n{TIME}\nLocation: {ELSEWHERE}");
            host.reply(ask("REDIRECT", SERVER, id, &more));
            let due = after(&host, TO_GO);
            host.client.on_closed(host.now);
            host.events();
            assert_eq!(host.client.next_deadline(), Some(due));
            if reconnects {
                host.connect(Security::Plain);
                let sent = host.sent_one();
                host.answer(sent.cseq(), 200, &format!("Session: {ID}"));
                host.now = Instant::from_nanos(due.as_nanos() - 1);
                host.client.on_deadline(host.now);
                let sent = host.sent_one();
                host.answer(sent.cseq(), 200, &format!("Session: {ID}"));
            }
            reach(&mut host, due);
            let events = host.events();
            assert_eq!(
                ended(&events, SessionEnd::Redirected, Some(ELSEWHERE)),
                [session]
            );
            // The TEARDOWN is written out, and its answer waited for from then on (§10.4): the
            // answer timer starts when the host takes the request to write it ([`Client::poll`]).
            assert_eq!(host.sent().len(), usize::from(reconnects));
            assert_eq!(
                host.client.next_deadline().is_some(),
                reconnects,
                "the TEARDOWN"
            );
        }
    }
}

/// A host that comes back late makes no keep-alive of a session that is over.
#[test]
fn a_redirect_that_was_due_before_the_next_connection() {
    let (mut host, session, _) = playing(1);
    host.reply(ask(
        "REDIRECT",
        SERVER,
        Some(ID),
        &format!("{DATE}\n{TIME}"),
    ));
    host.client.on_closed(host.now);
    host.events();
    host.wait(TO_GO);
    host.connect(Security::Plain);
    assert_eq!(
        ended(&host.events(), SessionEnd::Redirected, None),
        [session]
    );
    assert_eq!(host.written(), []);
}

/// A session the server names after it redirected the connection is redirected with it, before and
/// after the time.
#[test]
fn a_redirect_of_the_connection_counts_for_later_sessions() {
    for is_late in [false, true] {
        let (mut host, first, _) = playing(1);
        host.reply(ask("REDIRECT", SERVER, None, &format!("{DATE}\n{TIME}")));
        host.events();
        let due = after(&host, TO_GO);
        host.now = Instant::from_nanos(due.as_nanos() - 1);
        host.client.on_deadline(host.now);
        let sent = host.sent_one();
        host.answer(sent.cseq(), 200, &format!("Session: {ID}"));

        let second = host.client.open(Startup::Sequential).unwrap();
        host.setup(second, 4);
        let setup = host.sent_one().cseq();
        let named = setup_headers(OTHER_ID, 8);
        if !is_late {
            host.answer(setup, 200, &named);
            host.events();
        }
        reach(&mut host, due);
        let count = 2 - usize::from(is_late);
        let told = ended(&host.events(), SessionEnd::Redirected, None);
        assert_eq!(told, [first, second][..count]);
        let sent = host.sent();
        assert_eq!(sent.len(), count);
        for sent in sent {
            host.answer(sent.cseq(), 200, "");
        }
        assert_eq!(host.client.is_connected(), is_late);
        if !is_late {
            continue;
        }
        host.events();
        host.answer(setup, 200, &named);
        host.events();
        assert!(
            host.client.next_deadline().unwrap() <= host.now,
            "due already"
        );
        reach(&mut host, due);
        assert_eq!(
            ended(&host.events(), SessionEnd::Redirected, None),
            [second]
        );
        let sent = host.sent_one();
        assert_eq!(sent.header("Session"), Some(OTHER_ID));
        host.answer(sent.cseq(), 200, "");
        assert!(!host.client.is_connected());
    }
}

/// The connection is redirected although no session is left on it.
#[test]
fn a_redirected_connection_without_sessions_is_closed_in_time() {
    let mut host = Host::connected();
    host.reply(ask("REDIRECT", "*", None, &format!("{DATE}\n{TIME}")));
    let due = after(&host, TO_GO);
    assert_eq!(host.client.next_deadline(), Some(due));
    news(&mut host);
    reach(&mut host, due);
    assert!(is_close(&host.events()[0], Disconnect::Redirected));
    assert_eq!(host.written(), [Written::Close]);
    assert_eq!(host.client.next_deadline(), None);
}

/// The session leaves in its time, and with it the last reason for the connection.
#[test]
fn a_connection_ends_with_the_time_of_its_last_session() {
    let (mut host, _, _) = playing(1);
    host.reply(ask(
        "REDIRECT",
        SERVER,
        Some(ID),
        &format!("{DATE}\n{TIME}"),
    ));
    host.events();
    while host.client.sessions().next().is_some() {
        let next = host.client.next_deadline().unwrap();
        reach(&mut host, next);
        let sent = host.sent_one();
        assert!(host.client.is_connected());
        let is_over = sent.method == "TEARDOWN";
        let session = format!("Session: {ID}");
        host.answer(sent.cseq(), 200, if is_over { "" } else { &session });
    }
    let events = host.events();
    assert_eq!(events.len(), 2, "{events:#?}");
    assert!(is_close(&events[1], Disconnect::Redirected));
    assert_eq!(host.written(), [Written::Close]);
}

/// The two may fall together, and neither may be left due.
#[test]
fn a_redirect_and_an_unanswered_request_due_at_once() {
    let (mut host, session, _) = playing(1);
    let soon = "Terminate-Reason: Server-Admin;time=19960213T143030Z";
    host.reply(ask(
        "REDIRECT",
        SERVER,
        Some(ID),
        &format!("{DATE}\n{soon}"),
    ));
    host.events();
    host.client.options(None, &uri(SERVER), host.now).unwrap();
    host.sent();
    let due = after(&host, Duration::from_secs(10));
    assert_eq!(host.client.next_deadline(), Some(due));
    reach(&mut host, due);
    let events = host.events();
    // Everything about the connection and its sessions first, the end of the connection last
    // (docs/ENGINES.md rule 4, #5315).
    assert!(matches!(
        &events[..],
        [
            Event::Lost { .. },
            Event::SessionEnded { .. },
            Event::Disconnected(Disconnect::Unresponsive),
        ]
    ));
    assert_eq!(
        ended(&events[1..2], SessionEnd::Redirected, None),
        [session]
    );
    assert_eq!(host.client.next_deadline(), None);
    assert_eq!(host.written(), [Written::Close], "nobody to tell");
}

/// The host left in time by itself.
#[test]
fn a_session_torn_down_before_its_redirect_is_due() {
    let (mut host, session, _) = playing(1);
    host.reply(ask(
        "REDIRECT",
        SERVER,
        Some(ID),
        &format!("{DATE}\n{TIME}"),
    ));
    host.events();
    host.client
        .teardown(session, &uri(SERVER), host.now)
        .unwrap();
    let cseq = host.sent_one().cseq();
    host.answer(cseq, 200, "");
    let events = news(&mut host);
    assert_eq!(ended(&events[1..], SessionEnd::TornDown, None), [session]);
    assert_eq!(host.client.next_deadline(), None);
    assert!(host.client.is_connected());
}

/// §19.1: anybody on the way can send one. The client has one server for life.
#[test]
fn nothing_goes_to_the_new_location() {
    const PASSWORD: &str = "hunter2-secret";
    let mut host = Host::new(config(SERVER));
    host.client
        .set_credentials(Credentials::new("alice", PASSWORD));
    host.connect(Security::Tls);
    host.client.options(None, &uri(SERVER), host.now).unwrap();
    let cseq = host.sent_one().cseq();
    host.answer(cseq, 401, "WWW-Authenticate: Basic realm=\"r\"");
    let cseq = host.sent_one().cseq();
    host.answer(cseq, 200, "Public: OPTIONS");
    let session = host.ready(ID, 1);
    play(&mut host, session, ID);

    let more = format!("{DATE}\n{TIME}\nLocation: {ELSEWHERE}");
    let reply = host.reply(ask("REDIRECT", SERVER, Some(ID), &more));
    assert_eq!(reply.header("Authorization"), None);
    host.events();
    let there = uri(ELSEWHERE);
    let refused = host.client.options(None, &there, host.now);
    assert!(matches!(refused, Err(ClientError::AnotherServer)));
    let refused = host
        .client
        .play(session, &there, PlayRequest::new(), host.now);
    assert!(matches!(refused, Err(ClientError::AnotherServer)));
    let at = after(&host, TO_GO);
    host.now = at;
    host.client.on_deadline(at);
    for sent in host.sent() {
        assert_eq!(sent.uri, SERVER, "{sent:#?}");
        assert!(!format!("{sent:?}").contains("other.example.net"));
    }
    let events = host.events();
    let debug = format!("{:?} {events:?}", host.client);
    assert!(!debug.contains(PASSWORD));
}

// --- TEARDOWN -----------------------------------------------------------------------------------

#[test]
fn a_teardown_of_one_session() {
    for target in [SERVER, "*"] {
        let (mut host, session, _) = playing(2);
        let other = another(&mut host, OTHER_ID, 5);
        let more = "Terminate-Reason: Session-Timeout;user-msg=\"Good night\"";
        let reply = host.reply(ask("TEARDOWN", target, Some(ID), more));
        assert_eq!(reply.status, 200);
        assert_eq!(reply.header("Session"), None, "it is not there any more");
        let events = host.events();
        let (told, teardown) = teardown(&events[0]);
        assert_eq!(told, Some(session));
        let reason = TerminateReason::new(TerminateCause::SessionTimeout)
            .with_user_message("Good night")
            .unwrap();
        assert_eq!(teardown.reason(), Some(&reason));
        let over = ended(&events[1..], SessionEnd::TerminatedByServer, None);
        assert_eq!(over, [session]);
        assert_eq!(host.client.channel_owner(0), None, "its channels are free");
        assert_eq!(host.client.state(other), Some(SessionState::Ready));
        assert!(host.client.is_connected());
        // Nothing keeps it alive, and no TEARDOWN answers a TEARDOWN.
        assert_eq!(
            host.reply(ask("TEARDOWN", target, Some(ID), more)).status,
            454
        );
    }
}

/// With one stream its URI stands for the session (App. B.4).
#[test]
fn a_teardown_of_the_only_stream() {
    let (mut host, session, _) = playing(1);
    let stream = track(0);
    let more = "Terminate-Reason: x-power";
    let reply = host.reply(ask("TEARDOWN", stream.as_str(), Some(ID), more));
    assert_eq!(reply.status, 200);
    let events = host.events();
    let reason = teardown(&events[0]).1.reason().unwrap();
    assert_eq!(reason.cause().as_str(), "x-power");
    assert_eq!(host.client.state(session), None);
}

#[test]
fn a_teardown_without_a_reason_is_obeyed_and_reported() {
    for (more, reported) in [
        ("", ["Terminate-Reason"]),
        ("Terminate-Reason: a b", ["Terminate-Reason"]),
    ] {
        let (mut host, session, _) = playing(1);
        assert_eq!(
            host.reply(ask("TEARDOWN", SERVER, Some(ID), more)).status,
            200
        );
        let events = host.events();
        assert_eq!(damage(&events), reported);
        assert_eq!(teardown(&events[1]).1.reason(), None);
        assert_eq!(host.client.state(session), None);
    }
}

/// §13.7.2: every session and every request of the connection.
#[test]
fn a_teardown_of_everything() {
    let (mut host, first, _) = playing(2);
    let second = another(&mut host, OTHER_ID, 5);
    let untouched = host.client.open(Startup::Pipelined).unwrap();
    let options = host.client.options(None, &uri(SERVER), host.now).unwrap();
    host.sent();
    host.receive(ask(
        "TEARDOWN",
        "*",
        None,
        "Terminate-Reason: Internal-Error",
    ));
    let written = host.written();
    assert!(matches!(&written[..], [Written::Reply(reply)] if reply.status == 200));
    let events = host.events();
    let (told, teardown) = teardown(&events[0]);
    assert_eq!(told, None);
    let reason = TerminateReason::new(TerminateCause::InternalError);
    assert_eq!(teardown.reason(), Some(&reason));
    let over = ended(&events[1..3], SessionEnd::TerminatedByServer, None);
    assert_eq!(over, [first, second]);
    assert!(matches!(&events[3], Event::Lost { request, .. } if *request == options));
    assert!(is_close(&events[4], Disconnect::ServerTerminates));
    assert_eq!(events.len(), 5);
    assert_eq!(host.written(), [Written::Close]);
    assert_eq!(host.client.sessions().collect::<Vec<_>>(), [untouched]);
    assert_eq!(host.client.next_deadline(), None);
}

/// A session the server has not heard of on this connection is not managed by it (§10.2).
#[test]
fn a_teardown_of_everything_leaves_a_session_of_the_last_connection() {
    let transport = limits().transport.with_max_pending_requests(1);
    let limits = limits().with_transport(transport);
    let config = ClientConfig::new(&uri(SERVER), limits, Rtsp2Timings::rfc7826()).unwrap();
    for method in ["TEARDOWN", "REDIRECT"] {
        let mut host = Host::new(config.clone());
        host.connect(Security::Plain);
        let first = host.ready(ID, 1);
        let second = another(&mut host, OTHER_ID, 5);
        host.client.on_closed(host.now);
        host.connect(Security::Plain);
        // There is room for one keep-alive.
        let announced = host.sent_one();
        let (here, there) = match announced.header("Session") {
            Some(ID) => (first, second),
            _ => (second, first),
        };
        host.receive(ask(method, "*", None, "Terminate-Reason: Server-Admin"));
        host.events();
        assert_eq!(host.client.state(here), None, "{method}");
        assert_eq!(
            host.client.state(there),
            Some(SessionState::Ready),
            "{method}"
        );
        assert!(!host.client.is_connected());
    }
}

/// Nor does its redirection, until the session has had its keep-alive there.
#[test]
fn a_scheduled_redirect_is_for_the_sessions_the_server_has_there() {
    let transport = limits().transport.with_max_pending_requests(1);
    let limits = limits().with_transport(transport);
    let config = ClientConfig::new(&uri(SERVER), limits, Rtsp2Timings::rfc7826()).unwrap();
    let mut host = Host::new(config);
    host.connect(Security::Plain);
    host.ready(ID, 1);
    another(&mut host, OTHER_ID, 5);
    host.client.on_closed(host.now);
    host.connect(Security::Plain);
    let announced = host.sent_one();
    let soon = "Terminate-Reason: Server-Admin;time=19960213T143021Z";
    host.reply(ask("REDIRECT", "*", None, &format!("{DATE}\n{soon}")));
    host.events();
    let due = after(&host, Duration::from_secs(1));
    assert_eq!(host.client.next_deadline(), Some(due));
    reach(&mut host, due);
    assert_eq!(host.news().len(), 1, "the one session");
    let [left] = host.client.sessions().collect::<Vec<_>>()[..] else {
        panic!("the other session")
    };
    let id = host.client.session_id(left).unwrap().to_string();
    assert_ne!(announced.header("Session"), Some(id.as_str()));

    // Now there is room to tell the server of it, and with that it is on the connection.
    let teardown = host.sent_one();
    host.answer(announced.cseq(), 454, "");
    host.answer(teardown.cseq(), 200, "");
    host.client.on_deadline(host.now);
    assert_eq!(host.sent_one().header("Session"), Some(id.as_str()));
    let next = host.client.next_deadline().unwrap();
    reach(&mut host, next);
    assert_eq!(host.client.sessions().count(), 0);
}

/// What the server said of the connection is not said of a session it does not have there: neither
/// when the session has a time of its own, nor after the connection.
#[test]
fn a_session_of_the_last_connection_keeps_its_own_time() {
    let transport = limits().transport.with_max_pending_requests(1);
    let limits = limits().with_transport(transport);
    let config = ClientConfig::new(&uri(SERVER), limits, Rtsp2Timings::rfc7826()).unwrap();
    for has_its_own in [true, false] {
        let mut host = Host::new(config.clone());
        host.connect(Security::Plain);
        host.ready(ID, 1);
        another(&mut host, OTHER_ID, 5);
        let at = |seconds: u32| {
            format!("{DATE}\nTerminate-Reason: Server-Admin;time=19960213T1430{seconds}Z")
        };
        if has_its_own {
            for id in [ID, OTHER_ID] {
                host.reply(ask("REDIRECT", SERVER, Some(id), &at(24)));
            }
        }
        let own = has_its_own.then(|| after(&host, Duration::from_secs(4)));
        host.client.on_closed(host.now);
        host.connect(Security::Plain);
        host.sent_one();
        host.receive(ask("REDIRECT", "*", None, &at(26)));
        let shared = after(&host, Duration::from_secs(6));
        assert_eq!(host.client.next_deadline(), own.or(Some(shared)));
        host.client.on_closed(host.now);
        host.events();

        for (due, count) in own.map(|at| (at, 1)).into_iter().chain([(shared, 1)]) {
            assert_eq!(host.client.next_deadline(), Some(due));
            reach(&mut host, due);
            assert_eq!(host.events().len(), count);
        }
        assert_eq!(host.client.next_deadline(), None);
        assert_eq!(host.client.sessions().count(), usize::from(!has_its_own));
    }
}

/// Both ends may have the same idea at once. The session ends once.
#[test]
fn a_teardown_that_crosses_one_of_the_client() {
    for method in ["TEARDOWN", "REDIRECT"] {
        for (status, headers) in [(200, ""), (454, ""), (200, "Session: abcdefgh")] {
            let (mut host, session, _) = playing(1);
            another(&mut host, OTHER_ID, 5);
            let ours = host
                .client
                .teardown(session, &uri(SERVER), host.now)
                .unwrap();
            let cseq = host.sent_one().cseq();
            let reply = host.reply(ask(
                method,
                SERVER,
                Some(ID),
                "Terminate-Reason: Server-Admin",
            ));
            assert_eq!(reply.status, 200);
            let events = news(&mut host);
            assert_eq!(events.len(), 2, "{events:#?}");
            host.answer(cseq, status, headers);
            let events = news(&mut host);
            assert!(
                matches!(&events[..], [Event::Response { request, .. }] if *request == ours),
                "{method} {status}: {events:#?}"
            );
            assert_eq!(host.sent(), []);
        }
    }
}

/// The answer to a request the server had carried out before it ended the session.
#[test]
fn late_answers_of_an_ended_session_bring_nothing_back() {
    let (mut host, session, _) = playing(1);
    another(&mut host, OTHER_ID, 5);
    let now = host.now;
    host.client.pause(session, &uri(SERVER), now).unwrap();
    host.setup(session, 1);
    let sent = host.sent();
    host.reply(ask(
        "TEARDOWN",
        SERVER,
        Some(ID),
        "Terminate-Reason: Server-Admin",
    ));
    host.events();
    host.answer(
        sent[0].cseq(),
        200,
        &format!("Session: {ID}\nRange: npt=1-"),
    );
    host.answer(sent[1].cseq(), 200, &setup_headers(ID, 2));
    let events = news(&mut host);
    assert!(events.iter().all(|e| matches!(e, Event::Response { .. })));
    assert_eq!(events.len(), 2);
    assert_eq!(host.client.state(session), None);
    assert_eq!(host.client.channel_owner(2), None);
    assert_eq!(host.written(), []);
}

/// §18.33: the server drops the binding of a pipeline with its session, so what is behind it begins
/// another. Nobody asked for that one, and it might even play.
#[test]
fn a_session_begun_by_the_rest_of_a_pipeline_is_torn_down() {
    for by_the_host in [false, true] {
        let mut host = Host::connected();
        let session = host.client.open(Startup::Pipelined).unwrap();
        host.setup(session, 0);
        host.setup(session, 1);
        host.client
            .play(session, &uri(SERVER), PlayRequest::new(), host.now)
            .unwrap();
        let sent = host.sent();
        host.answer(sent[0].cseq(), 200, &setup_headers(ID, 0));
        if by_the_host {
            host.client.forget(session, host.now).unwrap();
        } else {
            host.reply(ask(
                "TEARDOWN",
                SERVER,
                Some(ID),
                "Terminate-Reason: Server-Admin",
            ));
        }
        host.events();

        host.answer(sent[1].cseq(), 200, &setup_headers(OTHER_ID, 2));
        let first = host.sent_one();
        assert_eq!(
            (&*first.method, &*first.uri),
            ("TEARDOWN", track(1).as_str())
        );
        assert_eq!(first.header("Session"), Some(OTHER_ID));
        let playing = format!("Session: {OTHER_ID}\nRange: npt=0-\nSeek-Style: RAP");
        host.answer(sent[2].cseq(), 200, &playing);
        let second = host.sent_one();
        assert_eq!((&*second.method, &*second.uri), ("TEARDOWN", SERVER));
        assert_eq!(second.header("Session"), Some(OTHER_ID));
        host.answer(first.cseq(), 455, "Allow: TEARDOWN");
        host.answer(second.cseq(), 200, "");
        assert_eq!(host.written(), []);
        assert_eq!(news(&mut host).len(), 2, "the two answers");
        assert_eq!(host.client.sessions().count(), 0);
    }
}

/// A 3xx for another request of the session ends it; the SETUP still in flight then begins a session
/// on the server that nobody owns, and the client tears it down on the URI and with the id it names.
#[test]
fn a_setup_in_flight_behind_a_3xx_begins_a_session_that_is_torn_down() {
    let mut host = Host::connected();
    let session = host.client.open(Startup::Pipelined).unwrap();
    host.setup(session, 0);
    host.setup(session, 1);
    let sent = host.sent();
    host.answer(sent[0].cseq(), 200, &setup_headers(ID, 0));
    host.client
        .options(Some(session), &uri(SERVER), host.now)
        .unwrap();
    let options = host.sent_one();
    host.answer(
        options.cseq(),
        301,
        &format!("Session: {ID}\nLocation: rtsp://other.example/movie"),
    );
    assert_eq!(host.client.state(session), None);
    host.events();
    host.sent();

    host.answer(sent[1].cseq(), 200, &setup_headers(OTHER_ID, 2));
    let teardown = host.sent_one();
    assert_eq!(
        (&*teardown.method, &*teardown.uri),
        ("TEARDOWN", track(1).as_str())
    );
    assert_eq!(teardown.header("Session"), Some(OTHER_ID));
}

/// A redirect ends A and B stays; forgetting B is as good as its ending, and the connection goes.
#[test]
fn forgetting_the_last_session_of_a_redirected_connection_closes_it() {
    let mut host = Host::connected();
    let a = host.ready(ID, 1);
    let b = another(&mut host, OTHER_ID, 5);
    host.reply(ask(
        "REDIRECT",
        SERVER,
        Some(ID),
        "Location: rtsp://other.example/movie\nTerminate-Reason: Server-Admin",
    ));
    let events = news(&mut host);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::SessionEnded { session, .. } if *session == a))
    );
    assert!(host.client.is_connected());

    host.client.forget(b, host.now).unwrap();
    assert!(!host.client.is_connected());
    let events = news(&mut host);
    assert!(
        events.iter().any(|e| is_close(e, Disconnect::Redirected)),
        "{events:#?}"
    );
    assert_eq!(host.written(), [Written::Close]);
}

/// §18.28 wants one absolute URI, §13.10 a complete one: anything else names no server, and a
/// relative one would name the server that is leaving. The redirect is told without a location.
#[test]
fn a_location_that_is_no_absolute_uri_is_reported_and_not_guessed() {
    for value in [
        "/movie",
        "other.example/movie",
        "\"\"",
        "//other.example/movie",
    ] {
        let (mut host, session, _) = playing(1);
        let headers = format!("Session: {ID}\nLocation: {value}\nTerminate-Reason: Server-Admin");
        host.reply(ask("REDIRECT", SERVER, Some(ID), &headers));
        let events = host.events();
        assert_eq!(damage(&events), ["Location"], "{value:?}");
        let redirected = events.iter().find_map(|e| match e {
            Event::Redirected { redirect, .. } => Some(redirect),
            _ => None,
        });
        assert_eq!(redirected.unwrap().location(), None, "{value:?}");
        let ended = events.iter().find_map(|e| match e {
            Event::SessionEnded {
                session: s,
                location,
                ..
            } if *s == session => Some(location),
            _ => None,
        });
        assert_eq!(ended.unwrap(), &None, "{value:?}");
    }
}

/// The host gets the URL as it was written, and a log does not get its password.
#[test]
fn credentials_in_a_location_reach_the_host_and_not_the_debug_output() {
    let (mut host, session, _) = playing(1);
    let url = "rtsp://user:hunter2@other.example/movie";
    let headers = format!("Session: {ID}\nLocation: {url}\nTerminate-Reason: Server-Admin");
    host.reply(ask("REDIRECT", SERVER, Some(ID), &headers));
    let events = news(&mut host);
    let told = events.iter().find_map(|e| match e {
        Event::Redirected { redirect, .. } => redirect.location(),
        _ => None,
    });
    assert_eq!(told.unwrap().url().as_str(), url);
    let ended = events.iter().find_map(|e| match e {
        Event::SessionEnded {
            session: s,
            location,
            ..
        } if *s == session => location.as_deref(),
        _ => None,
    });
    assert_eq!(ended.unwrap().password(), Some("hunter2"));
    let debug = format!("{events:?}");
    assert!(
        !debug.contains("hunter2") && !debug.contains("user:"),
        "{debug}"
    );
    assert!(debug.contains("other.example/movie"), "{debug}");
}

/// Only a success begins a session, and one that is known has its owner.
#[test]
fn an_answer_that_begins_no_session_is_followed_by_nothing() {
    for (status, id) in [(200, OTHER_ID), (454, "hijklmno"), (500, "hijklmno")] {
        let mut host = Host::connected();
        let other = another(&mut host, OTHER_ID, 5);
        let session = host.client.open(Startup::Pipelined).unwrap();
        host.setup(session, 0);
        let cseq = host.sent_one().cseq();
        host.client.forget(session, host.now).unwrap();
        host.answer(cseq, status, &setup_headers(id, 0));
        assert_eq!(host.sent(), [], "{status}");
        assert_eq!(host.client.sessions().collect::<Vec<_>>(), [other]);
    }
}

/// While the host has the session, an answer that names another is a fault to report, and not for the
/// client to act on.
#[test]
fn an_answer_that_names_another_session_is_only_reported() {
    let mut host = Host::connected();
    let session = host.client.open(Startup::Pipelined).unwrap();
    host.setup(session, 0);
    host.setup(session, 1);
    let sent = host.sent();
    host.answer(sent[0].cseq(), 200, &setup_headers(ID, 0));
    host.events();
    host.answer(sent[1].cseq(), 200, &setup_headers(OTHER_ID, 2));
    assert_eq!(damage(&host.events()), ["Session"]);
    assert_eq!(host.written(), []);
    assert_eq!(host.client.session_id(session).unwrap().as_str(), ID);
}

/// The server may take a URI for the aggregate that a SETUP then makes a stream. It would take a
/// TEARDOWN of it for one of that stream.
#[test]
fn a_stream_is_not_taken_for_the_aggregate_it_once_was() {
    let mut host = Host::connected();
    let session = host.ready(ID, 1);
    let was_aggregate = track(1);
    let now = host.now;
    host.client.pause(session, &was_aggregate, now).unwrap();
    let cseq = host.sent_one().cseq();
    host.answer(cseq, 200, &format!("Session: {ID}\nRange: npt=0-"));
    host.setup(session, 1);
    let cseq = host.sent_one().cseq();
    host.answer(cseq, 200, &setup_headers(ID, 2));
    host.reply(ask(
        "REDIRECT",
        SERVER,
        Some(ID),
        &format!("{DATE}\n{TIME}"),
    ));
    host.events();
    let due = after(&host, TO_GO);
    reach(&mut host, due);
    let mut torn_down = Vec::new();
    while let Some(Written::Request(sent)) = host.written().pop() {
        torn_down.push(sent.uri.clone());
        host.answer(sent.cseq(), 200, &format!("Session: {ID}"));
    }
    assert_eq!(torn_down, [track(0), track(1)].map(String::from));
}
