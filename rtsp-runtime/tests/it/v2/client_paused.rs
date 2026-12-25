//! A host that does not read the connection (`Client::set_reading`): the sessions are kept alive at
//! their rhythm however long that is, the room for requests of the host stays, and what waits in the
//! connection is matched when reading resumes.

use core::time::Duration;

use rtsp_runtime::StatusCode;
use rtsp_runtime::v2::{ClientConfig, Event, Rtsp2Timings, Security, SessionKey};

use super::host::{Host, SERVER, answer, limits, setup_headers, uri};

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
    let end = host.now.checked_add(time).unwrap();
    let mut cseqs = Vec::new();
    while host.now < end {
        let due = host.client.next_deadline().expect("a keep-alive is due");
        host.now = due.max(host.now);
        host.client.on_deadline(host.now).unwrap();
        cseqs.extend(host.sent().iter().map(|sent| {
            assert_eq!(sent.header("Session"), Some(ID));
            sent.cseq()
        }));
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
    assert_eq!(host.events(), []);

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
    assert_eq!(host.events(), []);
    assert!(host.client.is_connected());
    host.client.on_deadline(host.now).unwrap();
    assert_ne!(host.client.next_deadline(), host.now.checked_add(RESPONSE));
    host.wait(RESPONSE);
    host.client.on_deadline(host.now).unwrap();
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
    assert_eq!(host.events(), [], "no damage and no more events");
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
    host.client.on_deadline(host.now).unwrap();
    assert!(host.client.is_connected());
    host.now = due;
    host.client.on_deadline(host.now).unwrap();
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
    let _ = (answer, setup_headers);
}
