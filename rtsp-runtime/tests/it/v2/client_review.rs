//! Findings of an independent review of the first `v2::Client`, each as the reviewer hit it, and tests
//! for the changes to its code that no test had noticed.

use core::time::Duration;

use broadcast_auth::Credentials;
use broadcast_core::damage::DamageKind;
use rtsp_runtime::v2::{
    CSeq, ClientError, DescribeRequest, Disconnect, Event, ParameterRequest, PlayRequest, Security,
    SessionEnd, SessionKey, SessionState, Startup,
};
use url::Url;

use super::host::{Host, SERVER, answer, config, interleaved, setup_headers, track, uri};

const ID: &str = "abcdefgh";
const PLAYING: &str = "Session: abcdefgh\nRange: npt=0-\nSeek-Style: RAP";
const FIRST_NONCE: &str = "WWW-Authenticate: Digest realm=\"r\", nonce=\"n1\", qop=\"auth\"";
const STALE: &str = "WWW-Authenticate: Digest realm=\"r\", nonce=\"n2\", qop=\"auth\", stale=true";

fn with_credentials() -> Host {
    let mut host = Host::new(config(SERVER));
    host.client.set_credentials(Credentials::new("u", "p"));
    host.connect(Security::Plain);
    host
}

fn play(host: &mut Host, session: SessionKey, uri: &Url) {
    host.client
        .play(session, uri, PlayRequest::new(), host.now)
        .unwrap();
}

fn answer_next(host: &mut Host, status: u16, headers: &str) {
    let cseq = host.sent_one().cseq();
    host.answer(cseq, status, headers);
}

fn damage(events: &[Event]) -> Vec<(DamageKind, &'static str)> {
    let reports = events.iter().filter_map(|event| match event {
        Event::Damage(damage) => Some((damage.kind(), damage.what())),
        _ => None,
    });
    reports.collect()
}

// --- 401 ---------------------------------------------------------------------

/// Sent again, a SETUP would make a session that nobody knows.
#[test]
fn a_request_of_a_forgotten_session_is_not_sent_again() {
    let mut host = with_credentials();
    let session = host.client.open(Startup::Pipelined).unwrap();
    let request = host.setup(session, 0);
    let cseq = host.sent_one().cseq();
    host.client.forget(session, host.now).unwrap();
    host.answer(cseq, 401, FIRST_NONCE);
    assert_eq!(host.sent(), []);
    assert!(
        matches!(&host.events()[..], [Event::Response { request: told, answer, .. }]
        if *told == request && answer.status().code() == 401)
    );
}

#[test]
fn a_request_of_an_ended_session_is_not_sent_again() {
    let mut host = with_credentials();
    let session = host.ready(ID, 1);
    host.client
        .options(Some(session), &uri(SERVER), host.now)
        .unwrap();
    host.client.pause(session, &uri(SERVER), host.now).unwrap();
    let sent = host.sent();
    host.answer(sent[0].cseq(), 454, "");
    host.answer(sent[1].cseq(), 401, FIRST_NONCE);
    assert_eq!(host.sent(), []);
    assert_eq!(host.news().len(), 3);
}

/// The TEARDOWN is behind the SETUP now, and would be in front of it then.
#[test]
fn a_setup_is_not_sent_again_behind_a_teardown() {
    let mut host = with_credentials();
    let session = host.client.open(Startup::Pipelined).unwrap();
    host.setup(session, 0);
    host.client
        .teardown(session, &uri(SERVER), host.now)
        .unwrap();
    let sent = host.sent();
    host.answer(sent[0].cseq(), 401, FIRST_NONCE);
    assert_eq!(host.sent(), []);
}

/// The counts of the requests sent with `nonce`, in order.
fn counts(sent: &[super::host::Sent], nonce: &str) -> Vec<u32> {
    let values = sent
        .iter()
        .filter_map(|request| request.header("Authorization"));
    values
        .filter(|value| value.contains(&format!("nonce=\"{nonce}\"")))
        .map(|value| {
            let (_, count) = value.split_once("nc=").expect("a count");
            u32::from_str_radix(&count[..8], 16).unwrap()
        })
        .collect()
}

/// RFC 7616 §3.4: the count grows with every request that uses the nonce.
#[test]
fn a_nonce_is_counted_across_a_pipeline_and_after_a_stale_one() {
    let mut host = with_credentials();
    let session = host.client.open(Startup::Pipelined).unwrap();
    host.setup(session, 0);
    host.setup(session, 1);
    play(&mut host, session, &uri(SERVER));
    for request in host.sent() {
        host.answer(request.cseq(), 401, FIRST_NONCE);
    }
    let again = host.sent();
    assert_eq!(counts(&again, "n1"), [1, 2, 3]);

    // The nonce goes stale for the first two, and the third is still answered with the old one.
    host.answer(again[0].cseq(), 401, STALE);
    host.answer(again[1].cseq(), 401, STALE);
    host.client
        .describe(&uri(SERVER), DescribeRequest::new(), host.now)
        .unwrap();
    assert_eq!(counts(&host.sent(), "n2"), [1, 2, 3]);
    let old = FIRST_NONCE.replace("qop", "stale=true, qop");
    host.answer(again[2].cseq(), 401, &old);
    assert_eq!(counts(&host.sent(), "n1"), [4]);
}

#[test]
fn new_credentials_replace_the_answers_made_with_the_old_ones() {
    let mut host = with_credentials();
    let describe = |host: &mut Host| {
        let request = DescribeRequest::new();
        host.client
            .describe(&uri(SERVER), request, host.now)
            .unwrap();
    };
    describe(&mut host);
    answer_next(&mut host, 401, FIRST_NONCE);
    assert!(
        host.sent_one()
            .header("Authorization")
            .unwrap()
            .contains("\"u\"")
    );
    host.client
        .set_credentials(Credentials::new("somebody", "p"));
    describe(&mut host);
    let sent = host.sent_one();
    assert_eq!(sent.header("Authorization"), None);
    host.answer(sent.cseq(), 401, FIRST_NONCE);
    let value = host.sent_one();
    assert!(
        value
            .header("Authorization")
            .unwrap()
            .contains("\"somebody\"")
    );
}

// --- The end of a session ------------------------------------------------------

/// The server would make a new session of the SETUP, bound to the same pipeline.
#[test]
fn no_setup_behind_the_teardown_of_the_session() {
    for startup in [Startup::Pipelined, Startup::Sequential] {
        let mut host = Host::connected();
        let session = host.client.open(startup).unwrap();
        host.setup(session, 0);
        if startup == Startup::Sequential {
            answer_next(&mut host, 200, &setup_headers(ID, 0));
        }
        host.client
            .teardown(session, &uri(SERVER), host.now)
            .unwrap();
        let before = host.sent().len();
        assert!(before > 0);
        let refused = host
            .client
            .setup(session, &track(1), interleaved(2), host.now);
        assert!(refused.is_err(), "{refused:?}");
        assert_eq!(host.sent(), []);
    }
}

/// With the identifier known a SETUP behind the TEARDOWN of one stream is safe: at worst it is a 454.
#[test]
fn a_setup_behind_the_teardown_of_another_stream() {
    let mut host = Host::connected();
    let session = host.ready(ID, 2);
    host.client.teardown(session, &track(0), host.now).unwrap();
    host.setup(session, 2);
    assert!(
        host.sent()
            .iter()
            .all(|request| request.header("Session") == Some(ID))
    );
}

/// §12 has the answers in order. When they are not, the session comes out right all the same.
#[test]
fn a_teardown_answered_before_the_setups_it_followed() {
    let mut host = Host::connected();
    let session = host.client.open(Startup::Pipelined).unwrap();
    host.setup(session, 0);
    host.setup(session, 1);
    host.client.teardown(session, &track(1), host.now).unwrap();
    let sent = host.sent();
    host.answer(sent[2].cseq(), 200, &format!("Session: {ID}"));
    host.answer(sent[0].cseq(), 200, &setup_headers(ID, 0));
    host.answer(sent[1].cseq(), 200, &setup_headers(ID, 2));
    assert_eq!(host.client.state(session), Some(SessionState::Ready));
    assert_eq!(host.client.streams(session), [track(0)]);
    assert!(host.client.channel_owner(0).is_some());
    assert!(host.client.channel_owner(2).is_none(), "the stream is gone");
    assert_eq!(host.events().len(), 3);
}

/// The stream torn down was the only one, as the answer to the other SETUP shows afterwards.
#[test]
fn a_teardown_that_turns_out_to_have_been_the_last() {
    let mut host = Host::connected();
    let session = host.client.open(Startup::Pipelined).unwrap();
    host.setup(session, 0);
    host.setup(session, 1);
    host.client.teardown(session, &track(1), host.now).unwrap();
    let sent = host.sent();
    host.answer(sent[2].cseq(), 200, &format!("Session: {ID}"));
    host.answer(sent[1].cseq(), 200, &setup_headers(ID, 2));
    assert!(host.client.state(session).is_some());
    host.answer(sent[0].cseq(), 404, "");
    assert_eq!(host.client.state(session), None);
    let last = host.events().pop();
    assert!(matches!(
        last,
        Some(Event::SessionEnded {
            reason: SessionEnd::TornDown,
            ..
        })
    ));
}

/// No request has succeeded with an aggregate URI, so each stream is torn down, one after another.
#[test]
fn a_redirected_session_is_torn_down_stream_by_stream() {
    let mut host = Host::connected();
    let session = host.ready(ID, 3);
    host.client
        .options(Some(session), &uri(SERVER), host.now)
        .unwrap();
    answer_next(&mut host, 302, "Location: rtsp://other.example/movie");
    let still = format!("Session: {ID}");
    for (number, headers) in [(0, still.as_str()), (1, &still), (2, "")] {
        let teardown = host.sent_one();
        assert_eq!(teardown.method, "TEARDOWN");
        assert_eq!(teardown.uri, track(number).as_str());
        assert_eq!(teardown.header("Session"), Some(ID));
        host.answer(teardown.cseq(), 200, headers);
    }
    assert_eq!(host.sent(), []);
    assert_eq!(host.news().len(), 2, "the answer and the end");
}

#[test]
fn a_redirected_session_that_is_gone_is_left_alone() {
    let mut host = Host::connected();
    let session = host.ready(ID, 3);
    host.client
        .options(Some(session), &uri(SERVER), host.now)
        .unwrap();
    answer_next(&mut host, 302, "Location: rtsp://other.example/movie");
    answer_next(&mut host, 454, "");
    assert_eq!(host.sent(), []);
}

#[test]
fn a_redirected_teardown_is_not_followed_by_another() {
    let mut host = Host::connected();
    let session = host.ready(ID, 1);
    host.client
        .teardown(session, &uri(SERVER), host.now)
        .unwrap();
    answer_next(&mut host, 302, "Location: rtsp://other.example/movie");
    assert_eq!(host.client.state(session), None);
    assert_eq!(host.sent(), []);
}

#[test]
fn an_ended_session_gives_its_channels_back() {
    let mut host = Host::connected();
    let session = host.ready(ID, 1);
    host.client
        .teardown(session, &uri(SERVER), host.now)
        .unwrap();
    answer_next(&mut host, 200, "");
    assert!(host.client.channel_owner(0).is_none());
    host.ready("ijklmnop", 1);
    assert!(host.client.channel_owner(0).is_some());
}

// --- Keep-alive ----------------------------------------------------------------

fn wake(host: &mut Host) {
    host.now = host.client.next_deadline().unwrap();
    host.client.on_deadline(host.now);
}

/// §13.8, §13.9: only a request that succeeds has updated the timer.
#[test]
fn refused_requests_do_not_put_the_keep_alive_off() {
    let mut host = Host::connected();
    let session = host.ready(&format!("{ID};timeout=20"), 1);
    let mut signs_of_life = vec![host.now];
    for _ in 0..30 {
        host.wait(Duration::from_secs(8));
        while host
            .client
            .next_deadline()
            .is_some_and(|due| due <= host.now)
        {
            host.client.on_deadline(host.now);
            let sent = host.sent_one();
            assert_eq!(sent.method, "SET_PARAMETER");
            host.answer(sent.cseq(), 200, "");
            signs_of_life.push(host.now);
        }
        host.client
            .get_parameter(
                Some(session),
                &uri(SERVER),
                ParameterRequest::new(),
                host.now,
            )
            .unwrap();
        answer_next(&mut host, 451, &format!("Session: {ID}"));
    }
    for pair in signs_of_life.windows(2) {
        let gap = pair[1].checked_duration_since(pair[0]).unwrap();
        assert!(gap < Duration::from_secs(20), "{gap:?}");
    }
    assert!(signs_of_life.len() > 12, "240 seconds: {signs_of_life:?}");
}

/// A server that fails one keep-alive gets another before the session times out, and no storm of them.
#[test]
fn a_failed_keep_alive_is_tried_again_in_time() {
    let mut host = Host::connected();
    host.ready(&format!("{ID};timeout=20"), 1);
    let start = host.now;
    let mut tries = Vec::new();
    while tries.len() < 3 {
        wake(&mut host);
        answer_next(&mut host, 500, "");
        tries.push(host.now.checked_duration_since(start).unwrap().as_secs());
    }
    assert_eq!(tries, [10, 15, 20]);
}

/// §13.1 has the media or the aggregate URI for it, and a stream that was torn down is neither.
#[test]
fn a_keep_alive_never_names_a_stream_that_is_gone() {
    let mut host = Host::connected();
    let session = host.ready(ID, 1);
    play(&mut host, session, &track(0));
    answer_next(&mut host, 200, PLAYING);
    host.client.pause(session, &track(0), host.now).unwrap();
    answer_next(&mut host, 200, &format!("Session: {ID}\nRange: npt=0-"));
    host.setup(session, 1);
    answer_next(&mut host, 200, &setup_headers(ID, 2));
    host.client.teardown(session, &track(0), host.now).unwrap();
    answer_next(&mut host, 200, &format!("Session: {ID}"));
    wake(&mut host);
    assert_eq!(host.sent_one().uri, track(1).as_str());
}

/// An aggregate URI that the server refused is not one.
#[test]
fn a_refused_play_does_not_name_the_aggregate() {
    let mut host = Host::connected();
    let session = host.ready(ID, 1);
    play(&mut host, session, &uri("rtsp://example.com/wrong"));
    answer_next(&mut host, 404, &format!("Session: {ID}"));
    wake(&mut host);
    assert_eq!(host.sent_one().uri, track(0).as_str());
}

#[test]
fn the_time_the_server_asked_for_ends_with_its_next_answer() {
    let mut host = Host::connected();
    let session = host.ready(&format!("{ID};timeout=20"), 1);
    let options = |host: &mut Host| {
        host.client
            .options(Some(session), &uri(SERVER), host.now)
            .unwrap();
    };
    options(&mut host);
    answer_next(&mut host, 503, "Retry-After: 12");
    let held = host.now.checked_add(Duration::from_secs(12));
    assert_eq!(host.client.next_deadline(), held);
    options(&mut host);
    answer_next(&mut host, 200, "Public: OPTIONS");
    let due = host.now.checked_add(Duration::from_secs(10));
    assert_eq!(host.client.next_deadline(), due);
}

/// The timer must not stand still when nothing can be sent, or the host would spin on it.
#[test]
fn a_keep_alive_that_cannot_be_sent_is_due_again_later() {
    let last = CSeq::new(999_999_999).unwrap();
    let mut host = Host::new(config(SERVER).with_first_cseq(last));
    host.connect(Security::Plain);
    host.ready(ID, 1);
    host.now = host.client.next_deadline().unwrap();
    host.client.on_deadline(host.now);
    assert!(host.client.is_connected());
    let events = host.events();
    assert!(
        matches!(
            &events[..],
            [Event::KeepAliveNotSent { error, .. }]
                if matches!(&**error, ClientError::NumbersUsedUp("CSeq"))
        ),
        "the host is told the keep-alive could not be sent: {events:#?}"
    );
    assert_eq!(events.len(), 1, "once per failed attempt");
    assert!(host.client.next_deadline().unwrap() > host.now);
}

/// The failure of one leaves none of the others due.
#[test]
fn two_keep_alives_that_cannot_be_sent_are_both_due_again_later() {
    let last_but_one = CSeq::new(999_999_998).unwrap();
    let mut host = Host::new(config(SERVER).with_first_cseq(last_but_one));
    host.connect(Security::Plain);
    host.ready(ID, 1);
    host.ready("qrstuvwx", 1);
    host.now = host.client.next_deadline().unwrap();
    host.client.on_deadline(host.now);
    assert!(host.client.is_connected());
    let events = host.events();
    assert_eq!(events.len(), 2, "one event for each failed attempt");
    assert!(
        events.iter().all(|event| matches!(
            event,
            Event::KeepAliveNotSent { error, .. }
                if matches!(&**error, ClientError::NumbersUsedUp("CSeq"))
        )),
        "both sessions are told: {events:#?}"
    );
    assert!(host.client.next_deadline().unwrap() > host.now);
}

#[test]
fn a_keep_alive_answered_in_rtsp_1_0_is_told_as_refused() {
    let mut host = Host::connected();
    let session = host.ready(ID, 1);
    wake(&mut host);
    let cseq = host.sent_one().cseq();
    host.receive(format!("RTSP/1.0 501 No\r\nCSeq: {cseq}\r\n\r\n"));
    assert!(matches!(host.events()[..],
        [Event::KeepAliveRefused { session: told, status, .. }]
            if told == session && status.code() == 501));
}

#[test]
fn a_refused_keep_alive_of_a_forgotten_session_is_no_news() {
    let mut host = Host::connected();
    let session = host.ready(ID, 1);
    wake(&mut host);
    let cseq = host.sent_one().cseq();
    host.client.forget(session, host.now).unwrap();
    host.answer(cseq, 501, "");
    assert_eq!(host.sent(), []);
    assert!(host.events().is_empty());
}

/// The SETUP answer had no `Session`, and the PLAY answer has the timeout.
#[test]
fn a_timeout_that_first_comes_with_another_answer_is_honoured() {
    let mut host = Host::connected();
    let session = host.client.open(Startup::Pipelined).unwrap();
    host.setup(session, 0);
    play(&mut host, session, &uri(SERVER));
    let sent = host.sent();
    let nameless = setup_headers(ID, 0).replace(&format!("Session: {ID}\n"), "");
    host.answer(sent[0].cseq(), 200, &nameless);
    host.answer(
        sent[1].cseq(),
        200,
        &PLAYING.replace(ID, &format!("{ID};timeout=10")),
    );
    let timeout = host.client.session_timeout(session);
    assert_eq!(timeout, Some(Duration::from_secs(10)));
}

// --- What an answer, or none, leaves behind ---------------------------------------

/// §18.33: the answer names the session whenever there is one, also when the request failed.
#[test]
fn a_failed_request_of_a_pipeline_can_name_the_session() {
    let mut host = Host::connected();
    let session = host.client.open(Startup::Pipelined).unwrap();
    host.setup(session, 0);
    play(&mut host, session, &uri(SERVER));
    let sent = host.sent();
    let nameless = setup_headers(ID, 0).replace(&format!("Session: {ID}\n"), "");
    host.answer(sent[0].cseq(), 200, &nameless);
    host.answer(sent[1].cseq(), 457, &format!("Session: {ID}"));
    assert_eq!(host.client.session_id(session).unwrap().as_str(), ID);
}

#[test]
fn an_answer_in_rtsp_1_0_leaves_no_trace_in_the_session() {
    let mut host = Host::connected();
    let session = host.client.open(Startup::Sequential).unwrap();
    host.setup(session, 0);
    let cseq = host.sent_one().cseq();
    host.receive(format!("RTSP/1.0 400 No\r\nCSeq: {cseq}\r\n\r\n"));
    host.setup(session, 0);
}

/// A PLAY that was lost does not keep a stream from being set up.
#[test]
fn a_lost_request_leaves_no_trace_in_the_session() {
    let mut host = Host::connected();
    let session = host.ready(ID, 1);
    play(&mut host, session, &uri(SERVER));
    host.client.on_closed(host.now);
    host.connect(Security::Plain);
    host.setup(session, 1);
}

/// The PLAY and the PAUSE of one stream were allowed because the TEARDOWN of the other was on its way.
/// It failed, and the server took them all the same.
#[test]
fn a_server_that_allows_more_than_the_tables_is_believed() {
    let mut host = Host::connected();
    let session = host.ready(ID, 2);
    host.client.teardown(session, &track(1), host.now).unwrap();
    play(&mut host, session, &track(0));
    host.client.pause(session, &track(0), host.now).unwrap();
    let sent = host.sent();
    host.answer(sent[0].cseq(), 500, &format!("Session: {ID}"));
    host.answer(sent[1].cseq(), 200, PLAYING);
    assert_eq!(host.client.state(session), Some(SessionState::Play));
    host.answer(
        sent[2].cseq(),
        200,
        &format!("Session: {ID}\nRange: npt=0-"),
    );
    assert_eq!(host.client.state(session), Some(SessionState::Ready));
}

#[test]
fn a_message_that_never_ends_is_reported_with_the_timeout() {
    let mut host = Host::connected();
    host.client.options(None, &uri(SERVER), host.now).unwrap();
    host.sent();
    host.receive("RTSP/2.0 200 OK\r\nCSeq: 0\r\n");
    wake(&mut host);
    assert_eq!(
        damage(&host.events()),
        [(DamageKind::InputTruncated, "RTSP message")]
    );
}

/// App. D.1.1 with a server behind address translation: its path, on the host that was asked.
#[test]
fn a_base_on_another_server_gives_its_path_only() {
    let mut host = Host::connected();
    host.client
        .describe(&uri(SERVER), DescribeRequest::new(), host.now)
        .unwrap();
    let cseq = host.sent_one().cseq();
    host.receive(answer(cseq, 200, "Content-Base: rtsp://10.0.0.7/inside/"));
    let events = host.events();
    assert_eq!(
        damage(&events),
        [(DamageKind::MetadataSkipped, "Content-Base")]
    );
    let Some(Event::Response { answer, .. }) = events.last() else {
        panic!("an answer");
    };
    let track = answer.control_uri(Some("track1")).unwrap();
    assert_eq!(track.as_str(), "rtsp://example.com/inside/track1");
    assert_eq!(
        answer.control_uri(Some("rtsp://10.0.0.7/inside/track1")),
        None
    );
}

// --- Places the tests did not look at ------------------------------------------------

/// Until the server has named the session, a SETUP behind any TEARDOWN could make another one: the
/// first SETUP may have failed, and the TEARDOWN then took the only stream.
#[test]
fn no_setup_behind_any_teardown_while_the_session_has_no_name() {
    let mut host = Host::connected();
    let session = host.client.open(Startup::Pipelined).unwrap();
    host.setup(session, 0);
    host.setup(session, 1);
    host.client.teardown(session, &track(1), host.now).unwrap();
    let refused = host
        .client
        .setup(session, &track(2), interleaved(4), host.now);
    assert!(refused.is_err());
}

fn redirected(host: &mut Host) {
    let session = host.ready(ID, 2);
    host.client
        .options(Some(session), &uri(SERVER), host.now)
        .unwrap();
    answer_next(host, 302, "Location: rtsp://other.example/movie");
}

#[test]
fn the_clean_up_stops_when_the_session_is_over() {
    let mut host = Host::connected();
    redirected(&mut host);
    answer_next(&mut host, 200, "");
    assert_eq!(host.sent(), []);
}

#[test]
fn the_clean_up_answers_a_401_and_goes_on() {
    let mut host = with_credentials();
    redirected(&mut host);
    answer_next(&mut host, 401, FIRST_NONCE);
    let again = host.sent_one();
    assert_eq!(again.uri, track(0).as_str());
    assert!(again.header("Authorization").is_some());
    host.answer(again.cseq(), 200, &format!("Session: {ID}"));
    assert_eq!(host.sent_one().uri, track(1).as_str());
}

/// RTSP 1.0 knows nothing of the session, whatever its status says.
#[test]
fn an_rtsp_1_0_success_is_no_sign_of_life() {
    let mut host = Host::connected();
    host.ready(&format!("{ID};timeout=20"), 1);
    wake(&mut host);
    let keep_alive = host.sent_one();
    assert_eq!(keep_alive.header("User-Agent"), Some("rtsp-runtime"));
    let cseq = keep_alive.cseq();
    host.receive(format!("RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\n\r\n"));
    let soon = host.now.checked_add(Duration::from_secs(5));
    assert_eq!(host.client.next_deadline(), soon);
}

/// A request that was lost with its connection may never have arrived.
#[test]
fn a_lost_request_is_no_sign_of_life() {
    let mut host = Host::connected();
    let session = host.ready(&format!("{ID};timeout=20"), 1);
    host.wait(Duration::from_secs(8));
    host.client
        .options(Some(session), &uri(SERVER), host.now)
        .unwrap();
    host.client.on_closed(host.now);
    host.wait(Duration::from_secs(1));
    host.connect(Security::Plain);
    answer_next(&mut host, 500, "");
    let second_try = host.now.checked_add(Duration::from_secs(5));
    assert_eq!(host.client.next_deadline(), second_try);
}

#[test]
fn the_oldest_request_decides_when_the_server_is_unresponsive() {
    let mut host = Host::connected();
    host.client.options(None, &uri(SERVER), host.now).unwrap();
    host.sent_one();
    let due = host.now.checked_add(Duration::from_secs(10));
    host.wait(Duration::from_secs(3));
    host.client.options(None, &uri(SERVER), host.now).unwrap();
    host.sent_one();
    assert_eq!(host.client.next_deadline(), due);
}

/// The client gave the connection up first (the request was never answered and the deadline
/// passed, so a Close is pending) and THEN the host says the connection ended: no Close may
/// follow, and the end is told once, when the client gave the connection up.
#[test]
fn a_host_that_sees_the_end_itself_has_nothing_to_close() {
    let mut host = Host::connected();
    host.client.options(None, &uri(SERVER), host.now).unwrap();
    host.sent_one();
    wake(&mut host);
    host.client.on_closed(host.now);
    let events = host.events();
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, Event::Disconnected(_)))
            .count(),
        1,
        "no second Disconnected: {events:#?}"
    );
    assert!(matches!(
        events
            .iter()
            .find(|event| matches!(event, Event::Disconnected(_))),
        Some(Event::Disconnected(Disconnect::Unresponsive))
    ));
    assert_eq!(
        host.client.poll(host.now),
        None,
        "the host closed it: nothing to close"
    );
    assert_eq!(host.client.next_deadline(), None);
}

/// The host says that the connection ended while it is still up: the client says so once, as
/// [`Disconnect::Closed`], after the requests it had lost.
#[test]
fn the_closed_reason_is_told_once_and_lost_requests_before_it() {
    let mut host = Host::connected();
    host.client.options(None, &uri(SERVER), host.now).unwrap();
    host.sent_one();
    host.client.on_closed(host.now);
    assert!(matches!(
        host.events()[..],
        [Event::Lost { .. }, Event::Disconnected(Disconnect::Closed)],
    ));
    assert_eq!(host.client.poll(host.now), None, "nothing to close");
    assert_eq!(host.client.next_deadline(), None);
}

/// More nonces than are kept: the newest is always the one in use.
#[test]
fn a_server_with_many_nonces() {
    let mut host = with_credentials();
    for number in 0..20 {
        host.client
            .describe(&uri(SERVER), DescribeRequest::new(), host.now)
            .unwrap();
        answer_next(&mut host, 401, &STALE.replace("n2", &format!("n{number}x")));
        let again = host.sent_one();
        assert_eq!(
            counts(core::slice::from_ref(&again), &format!("n{number}x")),
            [1]
        );
        host.answer(again.cseq(), 200, "");
    }
}

/// `auth` is taken where there is a choice, and a server that insists on `auth-int` is answered with
/// the hash of the (empty) body in it, which `broadcast-auth` computes (#5152).
#[test]
fn a_challenge_that_covers_the_body_is_answered_rightly() {
    let challenged = |qop: &str| {
        let mut host = with_credentials();
        host.client.options(None, &uri(SERVER), host.now).unwrap();
        answer_next(&mut host, 401, &FIRST_NONCE.replace("\"auth\"", qop));
        host
    };
    let mut host = challenged("\"auth,auth-int\"");
    let again = host.sent_one();
    let value = again.header("Authorization").unwrap();
    assert!(value.contains("qop=auth,"), "{value}");

    let mut host = challenged("\"auth-int\"");
    let again = host.sent_one();
    let value = again.header("Authorization").unwrap();
    assert!(value.contains("qop=auth-int,"), "{value}");
}

/// The timeout in an answer about somebody else's session says nothing about ours.
#[test]
fn the_timeout_of_another_session_is_not_taken() {
    let mut host = Host::connected();
    let session = host.client.open(Startup::Pipelined).unwrap();
    host.setup(session, 0);
    play(&mut host, session, &uri(SERVER));
    let sent = host.sent();
    host.answer(sent[1].cseq(), 457, &format!("Session: {ID}"));
    host.answer(sent[0].cseq(), 200, &setup_headers("somebody;timeout=5", 0));
    let timeout = host.client.session_timeout(session);
    assert_eq!(timeout, Some(Duration::from_secs(60)));
}

#[test]
fn a_fragment_does_not_reach_the_request_line() {
    let mut host = Host::connected();
    let with_fragment = uri(&format!("{SERVER}#chapter"));
    host.client
        .describe(&with_fragment, DescribeRequest::new(), host.now)
        .unwrap();
    assert_eq!(host.sent_one().uri, SERVER);
}

fn described(headers: &str, status: u16) -> (rtsp_runtime::v2::Answer, Vec<Event>) {
    let mut host = Host::connected();
    host.client
        .describe(&uri(SERVER), DescribeRequest::new(), host.now)
        .unwrap();
    answer_next(&mut host, status, headers);
    let mut events = host.events();
    let Some(Event::Response { answer, .. }) = events.pop() else {
        panic!("an answer comes last");
    };
    (*answer, events)
}

/// App. D.1.1 gives the order of the base URIs.
#[test]
fn content_base_goes_before_content_location() {
    let both = "Content-Location: rtsp://example.com/b/\nContent-Base: rtsp://example.com/a/";
    let control = |headers| {
        let (answer, reports) = described(headers, 200);
        assert!(reports.is_empty());
        answer.control_uri(Some("t")).unwrap().to_string()
    };
    assert_eq!(control(both), "rtsp://example.com/a/t");
    assert_eq!(
        control("Content-Location: rtsp://example.com/b/"),
        "rtsp://example.com/b/t"
    );
    assert_eq!(control(""), "rtsp://example.com/movie/t");
}

/// §17.3 wants an absolute URI. A relative one can only mean one thing.
#[test]
fn a_relative_location_is_understood() {
    let (answer, _) = described("Location: ../other", 302);
    assert_eq!(
        answer.location().unwrap().as_str(),
        "rtsp://example.com/other"
    );
}

/// §13.3 asks for `Media-Range` in a good answer about media that is still growing.
#[test]
fn an_error_need_not_say_what_media_there_is() {
    let live = "Media-Properties: No-Seeking, Time-Progressing, Time-Duration=0";
    assert!(described(live, 404).1.is_empty());
    assert_eq!(
        damage(&described(live, 200).1),
        [(DamageKind::MetadataSkipped, "Media-Range")]
    );
}

/// Multicast is not unicast, although both are UDP.
#[test]
fn a_transport_of_another_delivery_was_not_offered() {
    use rtsp_runtime::v2::{
        AcceptRanges, RangeFormat, RtpProfile, SetupRequest, TransportOffer, TransportSpec,
    };
    let spec = TransportSpec::unicast(RtpProfile::Avp, None);
    let request = SetupRequest::new(
        TransportOffer::new([spec]).unwrap(),
        AcceptRanges::new([RangeFormat::Npt]).unwrap(),
    );
    let mut host = Host::connected();
    let session = host.client.open(Startup::Sequential).unwrap();
    host.client
        .setup(session, &track(0), request, host.now)
        .unwrap();
    let headers = setup_headers(ID, 0).replace(
        "RTP/AVP/TCP;unicast;interleaved=0-1",
        "RTP/AVP;multicast;dest_addr=\"233.252.0.1:7000\"",
    );
    answer_next(&mut host, 200, &headers);
    assert_eq!(
        damage(&host.events()),
        [(DamageKind::TrackDropped, "Transport")]
    );
}

/// A nonce is the server's within its realm: the same one in a second realm is answered for that
/// realm, and counts from one there.
#[test]
fn one_nonce_in_two_realms_is_answered_in_each() {
    let mut host = with_credentials();
    let challenge = |realm: &str| {
        format!("WWW-Authenticate: Digest realm=\"{realm}\", nonce=\"n1\", qop=\"auth\"")
    };
    let describe = |host: &mut Host| {
        host.client
            .describe(&uri(SERVER), DescribeRequest::new(), host.now)
            .unwrap();
    };
    describe(&mut host);
    answer_next(&mut host, 401, &challenge("a"));
    let first = host.sent_one();
    assert!(
        first
            .header("Authorization")
            .unwrap()
            .contains("realm=\"a\"")
    );
    host.answer(first.cseq(), 200, "");

    describe(&mut host);
    answer_next(&mut host, 401, &challenge("b"));
    let second = host.sent_one();
    let value = second.header("Authorization").unwrap();
    assert!(value.contains("realm=\"b\""), "{value}");
    assert_eq!(counts(core::slice::from_ref(&second), "n1"), [1]);
}

/// A PLAY is on its way when an answer redirects the session. If it takes effect, the server will not
/// take one stream of a playing session away (455, App. B), so the clean-up asks for the whole
/// session; if it fails, the streams go one by one as before.
fn redirected_with_a_play_in_flight(play_succeeds: bool) -> Host {
    let mut host = Host::connected();
    let session = host.ready(ID, 2);
    host.client
        .options(Some(session), &uri(SERVER), host.now)
        .unwrap();
    play(&mut host, session, &uri(SERVER));
    let sent = host.sent();
    assert_eq!(
        [sent[0].method.as_str(), sent[1].method.as_str()],
        ["OPTIONS", "PLAY"]
    );
    host.answer(sent[0].cseq(), 302, "Location: rtsp://other.example/movie");
    let first = host.sent_one();
    assert_eq!(
        (first.method.as_str(), first.uri.as_str()),
        ("TEARDOWN", track(0).as_str())
    );
    let still = format!("Session: {ID}");
    if play_succeeds {
        host.answer(sent[1].cseq(), 200, &still);
        host.answer(first.cseq(), 455, &still);
    } else {
        host.answer(sent[1].cseq(), 500, &still);
        host.answer(first.cseq(), 200, &still);
    }
    host
}

#[test]
fn a_redirected_session_whose_play_took_effect_is_torn_down_as_a_whole() {
    let mut host = redirected_with_a_play_in_flight(true);
    let whole = host.sent_one();
    assert_eq!(
        (whole.method.as_str(), whole.uri.as_str()),
        ("TEARDOWN", SERVER)
    );
    assert_eq!(whole.header("Session"), Some(ID));
    host.answer(whole.cseq(), 200, "");
    assert_eq!(host.sent(), []);
}

#[test]
fn a_redirected_session_whose_play_failed_is_torn_down_stream_by_stream() {
    let mut host = redirected_with_a_play_in_flight(false);
    let second = host.sent_one();
    assert_eq!(
        (second.method.as_str(), second.uri.as_str()),
        ("TEARDOWN", track(1).as_str())
    );
    host.answer(second.cseq(), 200, "");
    assert_eq!(host.sent(), []);
}

/// Only `max_auth_challenges` answers are kept: a nonce that fell out of them is counted from one
/// again, and the store does not grow with the nonces of a server that never repeats one.
#[test]
fn a_nonce_beyond_the_bound_is_forgotten() {
    let mut host = with_credentials();
    let challenge = |nonce: &str| {
        format!("WWW-Authenticate: Digest realm=\"r\", nonce=\"{nonce}\", qop=\"auth\"")
    };
    let describe = |host: &mut Host| {
        host.client
            .describe(&uri(SERVER), DescribeRequest::new(), host.now)
            .unwrap();
    };
    describe(&mut host);
    answer_next(&mut host, 401, &challenge("old"));
    let held = host.sent_one();
    assert_eq!(counts(core::slice::from_ref(&held), "old"), [1]);

    for number in 0..=super::host::limits().transport.max_auth_challenges {
        describe(&mut host);
        answer_next(&mut host, 401, &challenge(&format!("n{number}")));
        let again = host.sent_one();
        host.answer(again.cseq(), 200, "");
    }
    host.answer(
        held.cseq(),
        401,
        &challenge("old").replace("qop", "stale=true, qop"),
    );
    assert_eq!(counts(&host.sent(), "old"), [1]);
}
