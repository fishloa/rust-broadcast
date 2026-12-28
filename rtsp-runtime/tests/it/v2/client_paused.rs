//! A host that does not read the connection (`Client::set_reading`): the sessions are kept alive at
//! their rhythm however long that is, the room for requests of the host stays, and what waits in the
//! connection is matched when reading resumes.

use core::time::Duration;

use broadcast_auth::Credentials;
use broadcast_core::stage::Instant;
use rtsp_runtime::StatusCode;
use rtsp_runtime::v2::{ClientConfig, Event, Rtsp2Timings, Security, SessionKey, Startup};

use super::host::{Host, SERVER, limits, setup_headers, track, uri};

const ID: &str = "abcdefgh";
const TIMEOUT: Duration = Duration::from_secs(20);
const HALF: Duration = Duration::from_secs(10);
const RESPONSE: Duration = Duration::from_secs(7);
const HOUR: Duration = Duration::from_secs(3600);

fn session() -> (Host, SessionKey) {
    let timings = Rtsp2Timings::rfc7826().with_response_timeout(RESPONSE);
    let config = ClientConfig::new(&uri(SERVER), limits(), timings).unwrap();
    let mut host = Host::new(config);
    host.connect(Security::Plain);
    let timeout = TIMEOUT.as_secs();
    let session = host.ready(&format!("{ID};timeout={timeout}"), 1);
    (host, session)
}

/// The keep-alives the client sends in `time` while nobody reads, as the numbers they carry.
fn silent_for(host: &mut Host, time: Duration) -> Vec<u32> {
    silent_by_session(host, time)
        .into_iter()
        .map(|(cseq, _)| cseq)
        .collect()
}

fn silent_by_session(host: &mut Host, time: Duration) -> Vec<(u32, String)> {
    let end = host.now.checked_add(time).unwrap();
    let mut cseqs = Vec::new();
    while host.now < end {
        let due = host.client.next_deadline().expect("a keep-alive is due");
        host.now = due.max(host.now);
        host.client.on_deadline(host.now);
        cseqs.extend(
            host.sent()
                .iter()
                .map(|sent| (sent.cseq(), sent.header("Session").unwrap().to_owned())),
        );
        host.now = host.now.checked_add(Duration::from_millis(1)).unwrap();
    }
    cseqs
}

#[test]
fn keep_alives_go_on_at_their_rhythm_for_hours_and_leave_the_room_alone() {
    let (mut host, session) = session();
    host.client.set_reading(false, host.now);
    let cseqs = silent_for(&mut host, 2 * HOUR);
    let expected = (2 * HOUR).as_secs() / HALF.as_secs();
    let count = u64::try_from(cseqs.len()).unwrap();
    assert!(count >= expected - 1 && count <= expected + 1, "{count}");
    assert!(host.events().is_empty());

    let sent = host.client.options(None, &uri(SERVER), host.now);
    assert!(sent.is_ok(), "the room for the host's requests: {sent:?}");
    host.client
        .teardown(session, &uri(SERVER), host.now)
        .unwrap();
    assert_eq!(host.sent().len(), 2, "both of the host's requests go out");
}

#[test]
fn what_waits_in_the_connection_is_matched_in_any_order_and_number() {
    let (mut host, _) = session();
    host.client.set_reading(false, host.now);
    let cseqs = silent_for(&mut host, HOUR);
    assert!(cseqs.len() > 100);
    host.client.set_reading(true, host.now);
    assert_eq!(
        host.client.next_deadline(),
        host.now.checked_add(RESPONSE),
        "one response time for what waits"
    );
    let mut order: Vec<u32> = cseqs.iter().rev().copied().collect();
    order.swap(0, 50);
    for cseq in order {
        host.answer(cseq, 200, &format!("Session: {ID}"));
    }
    assert!(host.events().is_empty());
    assert!(host.client.is_connected());
    host.client.on_deadline(host.now);
    assert_ne!(host.client.next_deadline(), host.now.checked_add(RESPONSE));
    host.wait(RESPONSE);
    host.client.on_deadline(host.now);
    assert!(
        host.client.is_connected(),
        "nobody is late: everything was answered"
    );
}

#[test]
fn the_first_answer_that_says_the_session_is_gone_is_acted_on_and_the_rest_are_told_nothing() {
    let (mut host, session) = session();
    host.client.set_reading(false, host.now);
    let cseqs = silent_for(&mut host, HOUR);
    host.client.set_reading(true, host.now);
    let (first, rest) = cseqs.split_first().unwrap();
    host.answer(*first, 454, "");
    let news = host.news();
    assert!(
        matches!(news.as_slice(), [Event::SessionEnded { session: s, .. }] if *s == session),
        "{news:?}"
    );
    for cseq in rest {
        host.answer(*cseq, 454, "");
    }
    assert!(host.events().is_empty(), "no damage and no more events");
    assert!(host.client.is_connected());
}

#[test]
fn refused_keep_alives_of_the_run_are_told() {
    let (mut host, session) = session();
    host.client.set_reading(false, host.now);
    let cseqs = silent_for(&mut host, HALF * 3);
    host.client.set_reading(true, host.now);
    for cseq in &cseqs {
        host.answer(*cseq, 405, &format!("Session: {ID}"));
    }
    let refused = host
        .news()
        .into_iter()
        .filter(|event| matches!(event, Event::KeepAliveRefused { session: s, status, .. } if *s == session && *status == StatusCode::MethodNotAllowed))
        .count();
    assert!(refused >= 1, "{refused}");
}

#[test]
fn a_server_that_answers_nothing_after_the_pause_is_given_up_within_one_response_time() {
    let (mut host, _) = session();
    host.client.set_reading(false, host.now);
    silent_for(&mut host, HOUR);
    host.client.set_reading(true, host.now);
    let due = host.now.checked_add(RESPONSE).unwrap();
    host.wait(RESPONSE - Duration::from_millis(1));
    host.client.on_deadline(host.now);
    assert!(host.client.is_connected());
    host.now = due;
    host.client.on_deadline(host.now);
    assert!(!host.client.is_connected());
    let news = host.news();
    assert!(
        news.iter()
            .any(|event| matches!(event, Event::Disconnected(_))),
        "{news:?}"
    );
}

#[test]
fn requests_of_the_host_during_the_pause_are_answered_after_it() {
    let (mut host, session) = session();
    host.client.set_reading(false, host.now);
    let cseqs = silent_for(&mut host, HOUR);
    let request = host
        .client
        .teardown(session, &uri(SERVER), host.now)
        .unwrap();
    let teardown = host.sent_one();
    host.client.set_reading(true, host.now);
    for cseq in &cseqs {
        host.answer(*cseq, 200, &format!("Session: {ID}"));
    }
    host.answer(teardown.cseq(), 200, "");
    let news = host.news();
    assert!(
        news.iter()
            .any(|event| matches!(event, Event::Response { request: r, .. } if *r == request)),
        "{news:?}"
    );
}

#[test]
fn a_request_of_the_host_waiting_when_reading_stops_is_not_given_up_for_the_pause() {
    let (mut host, _) = session();
    let request = host.client.options(None, &uri(SERVER), host.now).unwrap();
    let options = host.sent_one();
    host.client.set_reading(false, host.now);
    let waits = host.client.next_deadline().unwrap();
    assert!(waits > host.now.checked_add(RESPONSE).unwrap(), "{waits:?}");
    silent_for(&mut host, HOUR);
    assert!(host.client.is_connected());
    assert!(host.events().is_empty());
    host.client.set_reading(true, host.now);
    host.answer(options.cseq(), 200, "");
    let news = host.news();
    assert!(
        news.iter()
            .any(|event| matches!(event, Event::Response { request: r, .. } if *r == request)),
        "{news:?}"
    );
}

#[test]
fn two_sessions_kept_alive_while_nobody_reads_are_each_matched_afterwards() {
    let (mut host, first) = session();
    let second = host
        .client
        .open(rtsp_runtime::v2::Startup::Sequential)
        .unwrap();
    host.client
        .setup(second, &track(1), super::host::interleaved(2), host.now)
        .unwrap();
    let cseq = host.sent_one().cseq();
    host.answer(cseq, 200, &setup_headers("ijklmnop;timeout=20", 2));
    host.events();
    host.client.set_reading(false, host.now);
    let sent = silent_by_session(&mut host, Duration::from_secs(75));
    for id in [ID, "ijklmnop"] {
        assert!(sent.iter().any(|(_, s)| s == id), "{id} is kept alive");
    }
    host.client.set_reading(true, host.now);
    for (cseq, id) in sent.iter().rev() {
        host.answer(*cseq, 200, &format!("Session: {id}"));
    }
    let _ = (first, second);
    assert!(host.events().is_empty());
    host.wait(RESPONSE);
    host.client.on_deadline(host.now);
    assert!(host.client.is_connected());
    assert!(host.events().is_empty());
}

const OTHER: &str = "ijklmnop";

fn two_sessions() -> (Host, SessionKey, SessionKey) {
    let (mut host, first) = session();
    let second = host.client.open(Startup::Sequential).unwrap();
    host.client
        .setup(second, &track(1), super::host::interleaved(2), host.now)
        .unwrap();
    let cseq = host.sent_one().cseq();
    host.answer(cseq, 200, &setup_headers(&format!("{OTHER};timeout=20"), 2));
    host.events();
    (host, first, second)
}

fn the_last_keep_alive_went_at(host: &Host) -> Instant {
    host.now.checked_sub(Duration::from_millis(1)).unwrap()
}

fn digest(cseq: u32) -> String {
    format!("WWW-Authenticate: Digest realm=\"r\", nonce=\"n{cseq}\", qop=\"auth\"")
}

#[test]
fn a_burst_of_answers_that_fail_sends_one_request_and_keeps_the_room() {
    for status in [401, 501] {
        let (mut host, _) = session();
        host.client
            .set_credentials(Credentials::new("alice", "secret"));
        host.client.set_reading(false, host.now);
        let cseqs = silent_for(&mut host, HOUR);
        host.client.set_reading(true, host.now);
        for cseq in &cseqs {
            let headers = if status == 401 {
                digest(*cseq)
            } else {
                String::new()
            };
            host.answer(*cseq, status, &headers);
        }
        let written = host.sent();
        assert!(written.len() <= 1, "{status}: {} requests", written.len());
        let room = host.client.options(None, &uri(SERVER), host.now);
        assert!(room.is_ok(), "{status}: {room:?}");
    }
}

#[test]
fn keep_alives_go_on_when_the_room_was_full_as_the_pause_began() {
    let (mut host, _) = session();
    let room = limits().transport.max_pending_requests;
    for _ in 0..room {
        host.client.options(None, &uri(SERVER), host.now).unwrap();
    }
    host.sent();
    host.client.set_reading(false, host.now);
    let cseqs = silent_for(&mut host, HOUR);
    let expected = HOUR.as_secs() / HALF.as_secs();
    let count = u64::try_from(cseqs.len()).unwrap();
    assert!(count >= expected - 1 && count <= expected + 1, "{count}");
}

#[test]
fn every_session_is_kept_alive_for_the_whole_pause_and_matched_afterwards() {
    let (mut host, _, _) = two_sessions();
    host.client.set_reading(false, host.now);
    let sent = silent_by_session(&mut host, HOUR);
    let expected = HOUR.as_secs() / HALF.as_secs();
    for id in [ID, OTHER] {
        let count = u64::try_from(sent.iter().filter(|(_, s)| s == id).count()).unwrap();
        assert!(
            count >= expected - 1 && count <= expected + 1,
            "{id}: {count}"
        );
    }
    host.client.set_reading(true, host.now);
    for (cseq, id) in sent.iter().rev() {
        host.answer(*cseq, 200, &format!("Session: {id}"));
    }
    assert!(host.events().is_empty());
    host.wait(RESPONSE);
    host.client.on_deadline(host.now);
    assert!(host.client.is_connected());
    assert!(host.events().is_empty());
}

#[test]
fn an_answer_that_comes_twice_does_not_stand_for_one_that_never_comes() {
    let (mut host, _) = session();
    host.client.set_reading(false, host.now);
    let cseqs = silent_for(&mut host, HALF * 4);
    assert!(cseqs.len() >= 3);
    host.client.set_reading(true, host.now);
    let (missing, rest) = cseqs.split_last().unwrap();
    for cseq in rest {
        host.answer(*cseq, 200, &format!("Session: {ID}"));
    }
    host.events();
    host.answer(rest[0], 200, &format!("Session: {ID}"));
    assert!(
        host.events().iter().any(|e| matches!(e, Event::Damage(_))),
        "the second answer finds no request"
    );
    host.wait(RESPONSE);
    host.client.on_deadline(host.now);
    assert!(!host.client.is_connected(), "{missing} was never answered");
}

#[test]
fn numbers_that_are_not_in_the_run_find_no_request() {
    let (mut host, _) = session();
    host.client.set_reading(false, host.now);
    let cseqs = silent_for(&mut host, HALF * 3);
    host.client.set_reading(true, host.now);
    let (first, last) = (cseqs[0], *cseqs.last().unwrap());
    for cseq in [first - 1, last + 5] {
        host.answer(cseq, 200, &format!("Session: {ID}"));
        let damage = host
            .events()
            .into_iter()
            .filter(|e| matches!(e, Event::Damage(_)));
        assert_eq!(damage.count(), 1, "{cseq}");
    }
}

#[test]
fn an_interim_answer_to_a_keep_alive_of_the_run_changes_nothing() {
    let (mut host, _) = session();
    host.client.set_reading(false, host.now);
    let cseqs = silent_for(&mut host, HALF * 3);
    host.client.set_reading(true, host.now);
    host.answer(cseqs[0], 100, "");
    assert!(host.events().is_empty());
    host.answer(cseqs[0], 200, &format!("Session: {ID}"));
    assert!(
        host.events().is_empty(),
        "the final answer still finds its request"
    );
}

#[test]
fn a_failure_of_one_keep_alive_of_the_run_brings_the_next_one_forward() {
    let (mut host, _) = session();
    host.client.set_reading(false, host.now);
    let cseqs = silent_for(&mut host, HALF * 6);
    let sent = the_last_keep_alive_went_at(&host);
    host.client.set_reading(true, host.now);
    host.answer(cseqs[0], 500, "");
    let quarter = sent.checked_add(HALF / 2).unwrap();
    assert_eq!(
        host.client.next_deadline().filter(|d| *d > host.now),
        Some(quarter)
    );
}

#[test]
fn a_run_counts_its_keep_alives_by_the_time_each_was_sent() {
    let (mut host, _) = session();
    host.client.set_reading(false, host.now);
    let cseqs = silent_for(&mut host, HOUR);
    let sent = the_last_keep_alive_went_at(&host);
    host.client.set_reading(true, host.now);
    let (last, rest) = cseqs.split_last().unwrap();
    for cseq in rest {
        host.answer(*cseq, 200, &format!("Session: {ID}"));
    }
    host.answer(*last, 500, "");
    let quarter = sent.checked_add(HALF / 2).unwrap();
    assert_eq!(
        host.client.next_deadline().filter(|d| *d > host.now),
        Some(quarter)
    );
}

#[test]
fn what_a_run_of_a_closed_connection_counted_is_forgotten_with_it() {
    let (mut host, _) = session();
    host.client.set_reading(false, host.now);
    silent_for(&mut host, HOUR);
    host.client.set_reading(true, host.now);
    host.client.on_closed(host.now);
    host.events();
    host.actions();
    host.wait(Duration::from_secs(1));
    host.connect(Security::Plain);
    let sent = host.sent_one();
    host.answer(sent.cseq(), 500, "");
    let quarter = host.now.checked_add(HALF / 2).unwrap();
    assert_eq!(host.client.next_deadline(), Some(quarter));
}

#[test]
fn a_connection_replaced_during_the_pause_is_judged_when_reading_resumes() {
    let (mut host, _) = session();
    host.client.set_reading(false, host.now);
    silent_for(&mut host, HALF * 3);
    host.client.on_closed(host.now);
    host.events();
    host.actions();
    host.wait(Duration::from_secs(1));
    host.connect(Security::Plain);
    silent_for(&mut host, HALF * 3);
    assert!(
        host.client.is_connected(),
        "nothing is late while nobody reads"
    );
    host.client.set_reading(true, host.now);
    host.wait(RESPONSE);
    host.client.on_deadline(host.now);
    assert!(!host.client.is_connected(), "the new server never answered");
}

#[test]
fn stopping_and_starting_again_does_not_keep_a_dead_server_from_being_found() {
    let (mut host, _) = session();
    host.client.options(None, &uri(SERVER), host.now).unwrap();
    host.sent();
    let mut cycles = 0;
    while host.client.is_connected() {
        cycles += 1;
        assert!(cycles < 100, "never found");
        host.client.set_reading(false, host.now);
        host.wait(Duration::from_secs(5));
        host.client.set_reading(true, host.now);
        host.wait(Duration::from_secs(1));
        host.client.on_deadline(host.now);
        host.actions();
    }
    assert!(
        cycles <= RESPONSE.as_secs(),
        "{cycles} cycles of one second of reading"
    );
}

#[test]
fn bytes_that_came_during_the_pause_give_what_still_waits_a_fresh_response_time() {
    let (mut host, _) = session();
    let lost = host.client.options(None, &uri(SERVER), host.now).unwrap();
    let answered = host.client.options(None, &uri(SERVER), host.now).unwrap();
    let sent = host.sent();
    host.wait(Duration::from_secs(3));
    host.client.set_reading(false, host.now);
    host.wait(HOUR);
    host.answer(sent[1].cseq(), 200, "");
    host.client.set_reading(true, host.now);
    host.events();
    host.wait(RESPONSE - Duration::from_secs(3));
    host.client.on_deadline(host.now);
    assert!(host.client.is_connected(), "{lost:?} {answered:?}");
    host.wait(Duration::from_secs(3));
    host.client.on_deadline(host.now);
    assert!(!host.client.is_connected());
}

/// A run whose members are taken to write all at once (the same reading of the clock): each is
/// found, though it is not the last of the run, and the session's life counts from that time,
/// not from the time the keep-alive was made.
#[test]
fn a_run_polled_all_at_once_counts_from_that_one_time() {
    let (mut host, _) = session();
    host.client.set_reading(false, host.now);
    let due1 = host.client.next_deadline().unwrap();
    host.now = due1;
    host.client.on_deadline(host.now);
    let due2 = host.client.next_deadline().unwrap();
    host.now = due2;
    host.client.on_deadline(host.now);
    host.wait(Duration::from_secs(1));
    let taken = host.now;
    let cseqs: Vec<u32> = host.sent().iter().map(|sent| sent.cseq()).collect();
    assert_eq!(cseqs.len(), 2, "two keep-alives wait to be written");
    host.client.set_reading(true, host.now);
    host.events();
    // The last one fails, which ends nothing; the first one succeeds: the session lives from
    // when the first was taken to write.
    host.answer(cseqs[1], 500, "");
    host.answer(cseqs[0], 200, &format!("Session: {ID}"));
    let due = host.client.next_deadline().unwrap();
    assert!(
        due >= taken.checked_add(HALF).unwrap(),
        "{due:?} must not be before {:?}",
        taken.checked_add(HALF).unwrap()
    );
    let _ = (due1, due2);
}

/// Two keep-alives of one run taken to write at different times: each counts from when it was
/// taken, and the session's life is that of the first one taken, answered.
#[test]
fn a_run_polled_one_by_one_counts_from_when_each_was_taken() {
    let (mut host, _) = session();
    host.client.set_reading(false, host.now);
    let due1 = host.client.next_deadline().unwrap();
    host.now = due1;
    host.client.on_deadline(host.now);
    host.wait(Duration::from_secs(6));
    let taken1 = host.now;
    let first = host.client.poll(taken1).expect("the first keep-alive");
    let due2 = host.client.next_deadline().unwrap();
    assert_eq!(due2, due1.checked_add(HALF).unwrap());
    host.now = due2;
    host.client.on_deadline(host.now);
    host.wait(Duration::from_secs(2));
    let taken2 = host.now;
    let second = host.client.poll(taken2).expect("the second keep-alive");
    let cseq = |action: &rtsp_runtime::v2::Action| match action {
        rtsp_runtime::v2::Action::Send(bytes) => {
            let sent = super::host::Sent::read(bytes);
            sent.cseq()
        }
        other => panic!("{other:?}"),
    };
    let (first, second) = (cseq(&first), cseq(&second));
    host.client.set_reading(true, host.now);
    host.events();
    host.answer(second, 500, "");
    host.answer(first, 200, &format!("Session: {ID}"));
    let due = host.client.next_deadline().unwrap();
    assert_eq!(
        due,
        taken1.checked_add(HALF).unwrap(),
        "the session lives from when the first keep-alive was taken to write"
    );
    let _ = taken2;
}

/// A request the host made but never polled never left: it has no answer timer, so reading
/// stopping and starting again does not start one and the server is not called unresponsive
/// for it.
#[test]
fn a_request_that_was_never_polled_gets_no_answer_timer_from_the_pause() {
    let (mut host, _) = session();
    host.client.options(None, &uri(SERVER), host.now).unwrap();
    let before = host.client.next_deadline();
    assert!(
        before.is_none_or(|due| due > host.now.checked_add(RESPONSE).unwrap()),
        "no answer timer yet: {before:?}"
    );
    host.client.set_reading(false, host.now);
    host.client.set_reading(true, host.now);
    assert_eq!(
        host.client.next_deadline(),
        before,
        "no timer for a request that never left"
    );
    host.wait(RESPONSE);
    host.client.on_deadline(host.now);
    assert!(host.client.is_connected(), "not called unresponsive");
    let events = host.events();
    assert!(
        events
            .iter()
            .all(|event| !matches!(event, Event::Disconnected(_))),
        "{events:#?}"
    );
    // Still there to be taken to write, and only then its timer starts: one response time
    // after the poll the server is unresponsive for it.
    host.sent_one();
    let due = host.now.checked_add(RESPONSE).unwrap();
    host.now = due;
    host.client.on_deadline(due);
    assert!(!host.client.is_connected());
    assert!(matches!(
        host.events().last(),
        Some(Event::Disconnected(
            rtsp_runtime::v2::Disconnect::Unresponsive
        ))
    ));
}
