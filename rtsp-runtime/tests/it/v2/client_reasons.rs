//! Every way a connection ends is one `Event::Disconnected(reason)`, the last event of that
//! connection, and never an `Err` (docs/ENGINES.md rules 2 and 4, #5315).

use broadcast_core::damage::{DamageKind, DamagePolicy, Disposition};
use rtsp_runtime::v2::{ClientConfig, Disconnect, Event, Rtsp2Timings, Security};

use super::host::{Host, SERVER, answer, config, limits, request, uri};

const ID: &str = "abcdefgh";

/// Exactly one `Disconnected`, last, with `reason`, and no `Err` was returned on the way.
fn one_last(events: &[Event], reason: &Disconnect) {
    let count = events
        .iter()
        .filter(|event| matches!(event, Event::Disconnected(_)))
        .count();
    assert_eq!(count, 1, "one Disconnected: {events:#?}");
    let Some(Event::Disconnected(told)) = events.last() else {
        panic!("the last event is the end of the connection: {events:#?}");
    };
    assert!(
        core::mem::discriminant(told) == core::mem::discriminant(reason),
        "{told:?} is not {reason:?}: {events:#?}"
    );
}

/// A host that looks only at events: it ignores every `Result` of an input and asks only for
/// the events. The last must be the `Disconnected` whose reason it named, and the input must
/// not have returned an `Err`.
fn only_events(host: &mut Host, act: impl FnOnce(&mut Host)) -> Vec<Event> {
    act(host);
    host.events()
}

#[test]
fn an_unanswered_request_ends_as_unresponsive() {
    let mut host = Host::connected();
    host.client.options(None, &uri(SERVER), host.now).unwrap();
    host.sent_one();
    host.now = host.client.next_deadline().unwrap();
    let events = only_events(&mut host, |host| host.client.on_deadline(host.now));
    one_last(&events, &Disconnect::Unresponsive);
}

#[test]
fn connection_close_ends_as_server_closes() {
    let mut host = Host::connected();
    host.client.options(None, &uri(SERVER), host.now).unwrap();
    let cseq = host.sent_one().cseq();
    let events = only_events(&mut host, |host| {
        host.receive(answer(cseq, 200, "Connection: close"));
    });
    one_last(&events, &Disconnect::ServerCloses);
}

#[test]
fn a_teardown_of_the_connection_ends_as_server_terminates() {
    let mut host = Host::connected();
    let _session = host.ready(ID, 1);
    let events = only_events(&mut host, |host| {
        host.receive(request(
            "TEARDOWN",
            "*",
            "CSeq: 0\nTerminate-Reason: Server-Admin",
        ));
    });
    one_last(&events, &Disconnect::ServerTerminates);
}

#[test]
fn a_redirect_of_the_connection_ends_as_redirected() {
    let mut host = Host::connected();
    let _session = host.ready(ID, 1);
    let events = only_events(&mut host, |host| {
        host.receive(request(
            "REDIRECT",
            "*",
            "CSeq: 0\nLocation: rtsp://other.example.net/movie/\nTerminate-Reason: Server-Admin",
        ));
    });
    one_last(&events, &Disconnect::Redirected);
}

#[test]
fn too_many_requests_ends_as_limit() {
    let limits = limits().with_max_unwritten_answers_per_session(2);
    let config = ClientConfig::new(&uri(SERVER), limits, Rtsp2Timings::rfc7826()).unwrap();
    let mut host = Host::new(config);
    host.connect(Security::Plain);
    let options = request("OPTIONS", "*", "CSeq: 0");
    let events = only_events(&mut host, |host| {
        host.receive(options.repeat(4));
    });
    assert!(
        matches!(
            events.last(),
            Some(Event::Disconnected(Disconnect::Limit(limit))) if limit.what == "unwritten answers"
        ),
        "the cap of unwritten answers is a limit the server exceeded: {events:#?}"
    );
    let count = events
        .iter()
        .filter(|event| matches!(event, Event::Disconnected(_)))
        .count();
    assert_eq!(count, 1);
}

#[test]
fn a_message_that_cannot_be_read_ends_as_unreadable() {
    let mut host = Host::connected();
    let events = only_events(&mut host, |host| {
        host.receive(b"RTSP/9.9 OK\r\n\r\n");
    });
    assert!(
        matches!(
            events.last(),
            Some(Event::Disconnected(Disconnect::Unreadable(_)))
        ),
        "{events:#?}"
    );
    let count = events
        .iter()
        .filter(|event| matches!(event, Event::Disconnected(_)))
        .count();
    assert_eq!(count, 1);
}

#[test]
fn a_refused_report_ends_as_damage() {
    let policy = DamagePolicy::default().with_kind(DamageKind::MetadataSkipped, Disposition::Fail);
    let mut host = Host::new(config(SERVER).with_damage_policy(policy));
    host.connect(Security::Plain);
    host.client.options(None, &uri(SERVER), host.now).unwrap();
    let cseq = host.sent_one().cseq();
    let events = only_events(&mut host, |host| {
        host.receive(answer(cseq, 200, "CSeq: 1"));
    });
    assert!(
        matches!(
            events.last(),
            Some(Event::Disconnected(Disconnect::Damage(damage))) if damage.kind() == DamageKind::MetadataSkipped
        ),
        "{events:#?}"
    );
    let count = events
        .iter()
        .filter(|event| matches!(event, Event::Disconnected(_)))
        .count();
    assert_eq!(count, 1);
}

#[test]
fn the_host_saying_closed_ends_as_closed() {
    let mut host = Host::connected();
    let events = only_events(&mut host, |host| host.client.on_closed(host.now));
    one_last(&events, &Disconnect::Closed);
}

/// A host that never looks at a `Result` (the inputs of a failure are no `Err`) sees every
/// failure as its one `Disconnected` event: it checks `on_data` returns and no other fact.
#[test]
fn a_host_that_only_reads_events_sees_every_failure() {
    type Case = Box<dyn Fn(&mut Host) -> Vec<Event>>;
    let cases: Vec<Case> = vec![
        // Unreadable.
        Box::new(|host| {
            host.client
                .on_data(b"RTSP/9.9 OK\r\n\r\n", host.now)
                .unwrap();
            host.events()
        }),
        // The host said closed.
        Box::new(|host| {
            host.client.on_closed(host.now);
            host.events()
        }),
        // Unresponsive: a polled request and its deadline.
        Box::new(|host| {
            host.client.options(None, &uri(SERVER), host.now).unwrap();
            host.sent_one();
            let due = host.client.next_deadline().unwrap();
            host.client.on_deadline(due);
            host.events()
        }),
    ];
    for case in cases {
        let mut host = Host::connected();
        let events = case(&mut host);
        assert!(
            matches!(events.last(), Some(Event::Disconnected(_))),
            "the failure is the last event: {events:#?}"
        );
    }
}

/// Every way a failure used to come back as `Err(ClientError::...)` is an event now: no `Err`
/// for the server, the network, the time or the damage policy (rule 2).
#[test]
fn no_peer_failure_is_an_err() {
    let mut host = Host::connected();
    // The engine's inputs of a failure return `Ok(())`, or nothing.
    assert!(
        host.client
            .on_data(b"RTSP/9.9 OK\r\n\r\n", host.now)
            .is_ok()
    );
    assert!(!host.client.is_connected());
    host.events();
    // The host takes the close it was given, and only then is a further call with no connection
    // left the caller's mistake, an `Err`.
    assert_eq!(host.actions(), [rtsp_runtime::v2::Action::Close]);
    assert!(host.client.on_data(b"x", host.now).is_err());
}
