//! The version probe against answers written from RFC 7826 Appendix H.

use core::time::Duration;

use broadcast_core::Profile;
use broadcast_core::stage::Instant;
use broadcast_net::timeouts::Timeouts;
use rtsp_runtime::StatusCode;
use rtsp_runtime::v2::{
    Event, NoAnswerReason, Probe, ProbeAction, ProbeConfig, ProbeError, ProbeOutcome, Security,
    V1Cause,
};

use super::host::{config, limits, uri};

const TIMEOUT: Duration = Duration::from_secs(5);
const RESOURCE: &str = "rtsp://example.com/movie";

fn start() -> Instant {
    Instant::from_millis(10)
}

fn probe_with(resource: &str) -> (Probe, Vec<u8>) {
    let config = ProbeConfig::new(
        config(RESOURCE),
        uri(resource),
        Security::Plain,
        limits().transport,
        Timeouts::for_profile(Profile::Device).with_handshake(TIMEOUT),
    );
    let mut probe = Probe::new(config, start()).unwrap();
    let Some(ProbeAction::Write(request)) = probe.poll() else {
        panic!("the request");
    };
    assert!(probe.poll().is_none());
    (probe, request)
}

fn fresh() -> (Probe, Vec<u8>) {
    probe_with(RESOURCE)
}

fn cseq(request: &[u8]) -> u32 {
    let text = String::from_utf8_lossy(request);
    let line = text.lines().find(|l| l.starts_with("CSeq:")).unwrap();
    line[5..].trim().parse().unwrap()
}

fn answer(version: &str, status: &str, cseq: Option<u32>) -> Vec<u8> {
    let mut text = format!("{version} {status}\r\n");
    if let Some(cseq) = cseq {
        text.push_str(&format!("CSeq: {cseq}\r\n"));
    }
    text.push_str("Public: OPTIONS, DESCRIBE\r\n\r\n");
    text.into_bytes()
}

/// What a host does: feeds pieces until there is an outcome, and keeps the pieces after it.
fn run(wire: &[u8], pieces: usize) -> (Option<ProbeOutcome>, Vec<u8>) {
    let (mut probe, _) = fresh();
    let size = wire.len().div_ceil(pieces).max(1);
    let mut rest = wire.chunks(size);
    for piece in rest.by_ref() {
        probe.on_data(piece, start()).unwrap();
        if probe.has_outcome() {
            break;
        }
    }
    (probe.take_outcome(), rest.flatten().copied().collect())
}

#[test]
fn the_probe_asks_options_about_the_resource_in_rtsp_2_0_without_credentials() {
    let (probe, request) = probe_with("rtsp://user:secret@example.com/movie");
    let text = String::from_utf8(request).unwrap();
    assert!(
        text.starts_with("OPTIONS rtsp://example.com/movie RTSP/2.0\r\n"),
        "{text}"
    );
    assert!(!text.contains("secret") && !text.to_lowercase().contains("authorization"));
    assert_eq!(probe.next_deadline(), start().checked_add(TIMEOUT));
}

#[test]
fn an_answer_in_rtsp_2_0_makes_the_connection_a_client_whose_cseq_goes_on() {
    let (mut probe, request) = fresh();
    let first = cseq(&request);
    probe
        .on_data(&answer("RTSP/2.0", "200 OK", Some(first)), start())
        .unwrap();
    let Some(ProbeOutcome::V2 {
        mut client,
        options,
        events,
        ..
    }) = probe.take_outcome()
    else {
        panic!("V2");
    };
    assert_eq!(options.status(), StatusCode::Ok);
    assert!(events.is_empty());
    assert_eq!(probe.next_deadline(), None);
    let next = client.options(None, &uri(RESOURCE), start()).unwrap();
    let Some(rtsp_runtime::v2::Action::Write(bytes)) = client.poll() else {
        panic!("a request");
    };
    assert_eq!(cseq(&bytes), first + 1, "{next}");
}

#[test]
fn any_status_but_505_in_rtsp_2_x_is_rtsp_2() {
    for status in [
        "401 Unauthorized",
        "404 Not Found",
        "200 OK",
        "551 Option not supported",
        "500 Internal Server Error",
    ] {
        let (mut probe, request) = fresh();
        probe
            .on_data(&answer("RTSP/2.0", status, Some(cseq(&request))), start())
            .unwrap();
        assert!(
            matches!(probe.take_outcome(), Some(ProbeOutcome::V2 { .. })),
            "{status}"
        );
    }
}

#[test]
fn bytes_after_an_answer_in_2_0_are_read_by_the_client() {
    let (mut probe, request) = fresh();
    let mut wire = answer("RTSP/2.0", "200 OK", Some(cseq(&request)));
    wire.extend_from_slice(&[b'$', 4, 0, 3, 9, 9, 9]);
    probe.on_data(&wire, start()).unwrap();
    let Some(ProbeOutcome::V2 { mut client, .. }) = probe.take_outcome() else {
        panic!("V2");
    };
    let Some(Event::Media { frame, .. }) = client.next_event() else {
        panic!("the frame that followed");
    };
    assert_eq!(
        (frame.channel, frame.payload.as_ref()),
        (4, &[9u8, 9, 9][..])
    );
}

#[test]
fn an_answer_in_2_0_split_anywhere_is_the_same_answer() {
    let (_, request) = fresh();
    let mut wire = answer("RTSP/2.0", "200 OK", Some(cseq(&request)));
    wire.extend_from_slice(&[b'$', 0, 0, 1, 7]);
    for pieces in 1..=wire.len() {
        let (outcome, rest) = run(&wire, pieces);
        let Some(ProbeOutcome::V2 {
            mut client,
            options,
            ..
        }) = outcome
        else {
            panic!("V2 in {pieces} pieces: {outcome:?}");
        };
        client.on_data(&rest, start()).unwrap();
        assert_eq!(options.status(), StatusCode::Ok);
        assert!(
            matches!(client.next_event(), Some(Event::Media { .. })),
            "{pieces}"
        );
    }
}

#[test]
fn an_answer_in_rtsp_1_0_is_v1_with_the_bytes_after_it_and_the_next_cseq() {
    let (_, request) = fresh();
    let first = cseq(&request);
    let tail = b"RTSP/1.0 200 OK\r\nCSeq: 99\r\n\r\n$\x00\x00\x01x";
    for status in [
        "200 OK",
        "400 Bad Request",
        "501 Not Implemented",
        "505 RTSP Version Not Supported",
    ] {
        let mut wire = answer("RTSP/1.0", status, Some(first));
        wire.extend_from_slice(tail);
        for pieces in [1, 2, 3, wire.len()] {
            let (outcome, rest) = run(&wire, pieces);
            let Some(ProbeOutcome::V1 {
                cause,
                next_cseq,
                leftover,
                status: got,
                ..
            }) = outcome
            else {
                panic!("V1 for {status} in {pieces}");
            };
            assert_eq!(cause, V1Cause::AnsweredInRtsp1);
            assert_eq!(next_cseq, first + 1);
            assert_eq!(
                [leftover, rest].concat(),
                tail,
                "{status} in {pieces} pieces"
            );
            assert_eq!(got.code(), status[..3].parse::<u16>().unwrap());
        }
    }
}

#[test]
fn a_505_in_rtsp_2_0_is_v1() {
    let (mut probe, request) = fresh();
    probe
        .on_data(
            &answer(
                "RTSP/2.0",
                "505 RTSP Version Not Supported",
                Some(cseq(&request)),
            ),
            start(),
        )
        .unwrap();
    let Some(ProbeOutcome::V1 {
        cause, leftover, ..
    }) = probe.take_outcome()
    else {
        panic!("V1");
    };
    assert_eq!(cause, V1Cause::VersionNotSupported);
    assert!(leftover.is_empty());
}

#[test]
fn a_1_0_server_that_leaves_the_cseq_out_is_still_heard_and_a_2_0_one_is_not() {
    let (mut probe, _) = fresh();
    probe
        .on_data(&answer("RTSP/1.0", "400 Bad Request", None), start())
        .unwrap();
    assert!(matches!(
        probe.take_outcome(),
        Some(ProbeOutcome::V1 { .. })
    ));

    let (mut probe, _) = fresh();
    probe
        .on_data(&answer("RTSP/2.0", "200 OK", None), start())
        .unwrap();
    assert!(probe.take_outcome().is_none(), "noise, not an answer");
}

#[test]
fn an_answer_to_another_request_is_not_the_answer() {
    let (mut probe, request) = fresh();
    let other = cseq(&request) + 5;
    probe
        .on_data(&answer("RTSP/1.0", "200 OK", Some(other)), start())
        .unwrap();
    probe
        .on_data(&answer("RTSP/2.0", "200 OK", Some(other)), start())
        .unwrap();
    assert!(probe.take_outcome().is_none());
    probe
        .on_data(&answer("RTSP/2.0", "200 OK", Some(cseq(&request))), start())
        .unwrap();
    assert!(matches!(
        probe.take_outcome(),
        Some(ProbeOutcome::V2 { .. })
    ));
}

#[test]
fn an_interim_answer_is_not_the_answer() {
    let (mut probe, request) = fresh();
    let first = cseq(&request);
    probe
        .on_data(&answer("RTSP/2.0", "100 Continue", Some(first)), start())
        .unwrap();
    assert!(probe.take_outcome().is_none());
    probe
        .on_data(&answer("RTSP/2.0", "200 OK", Some(first)), start())
        .unwrap();
    assert!(matches!(
        probe.take_outcome(),
        Some(ProbeOutcome::V2 { .. })
    ));
}

#[test]
fn silence_is_no_answer_at_the_timeout_and_the_connection_is_closed() {
    let (mut probe, _) = fresh();
    let due = start().checked_add(TIMEOUT).unwrap();
    probe.on_deadline(due.checked_sub(Duration::from_nanos(1)).unwrap());
    assert!(!probe.has_outcome());
    probe.on_deadline(due);
    assert!(matches!(
        probe.take_outcome(),
        Some(ProbeOutcome::NoAnswer(NoAnswerReason::TimedOut))
    ));
    assert_eq!(probe.poll(), Some(ProbeAction::Close));
    assert_eq!(probe.next_deadline(), None);
}

#[test]
fn a_connection_that_closes_is_no_answer_and_is_not_closed_again() {
    let (mut probe, _) = fresh();
    probe.on_closed();
    assert!(matches!(
        probe.take_outcome(),
        Some(ProbeOutcome::NoAnswer(NoAnswerReason::Closed))
    ));
    assert!(probe.poll().is_none());
}

#[test]
fn a_flood_without_an_answer_is_cut_off_at_the_callers_cap() {
    let (mut probe, _) = fresh();
    let cap = limits().transport.max_inbound_bytes;
    let chunk = vec![b'x'; 4096];
    let mut sent = 0;
    while !probe.has_outcome() {
        probe.on_data(&chunk, start()).unwrap();
        sent += chunk.len();
        assert!(
            sent <= cap + 4 * chunk.len().max(limits().transport.max_head_bytes),
            "{sent}"
        );
    }
    let Some(ProbeOutcome::NoAnswer(reason)) = probe.take_outcome() else {
        panic!("no answer");
    };
    assert!(
        matches!(reason, NoAnswerReason::TooMuch | NoAnswerReason::Unreadable),
        "{reason}"
    );
    assert_eq!(probe.poll(), Some(ProbeAction::Close));
}

#[test]
fn nothing_is_taken_after_the_outcome() {
    let (mut probe, request) = fresh();
    probe
        .on_data(&answer("RTSP/1.0", "200 OK", Some(cseq(&request))), start())
        .unwrap();
    assert!(matches!(
        probe.on_data(b"x", start()),
        Err(ProbeError::Over)
    ));
    assert!(probe.take_outcome().is_some());
    assert!(probe.take_outcome().is_none());
}

#[test]
fn garbage_after_the_answer_in_the_same_piece_is_not_the_answers_fault() {
    let (_, request) = fresh();
    let first = cseq(&request);
    let mut wire = answer("RTSP/2.0", "200 OK", Some(first));
    wire.extend_from_slice(b"\x01\x02 not a message\r\r\n\r\n");
    for pieces in [1, 2, wire.len()] {
        let (outcome, _) = run(&wire, pieces);
        assert!(
            matches!(outcome, Some(ProbeOutcome::V2 { .. })),
            "{pieces}: {outcome:?}"
        );
    }
}

/// The bytes `cargo fuzz` found (`rtsp2_router`), with the CSeq the probe sent in place of `@`.
#[test]
fn the_fuzz_finding_gives_the_verdict_it_gives_in_pieces() {
    let (_, request) = fresh();
    let mut wire = Vec::new();
    for byte in [
        82, 84, 83, 80, 4, 82, 84, 83, 80, 47, 50, 46, 48, 32, 50, 48, 49, 32, 79, 75, 13, 10, 67,
        83, 101, 113, 58, 32, 79, 75, 13, 10, 67, 83, 101, 113, 58, 32, 64, 13, 13, 10, 67, 132,
        101, 83, 132, 132, 132, 83, 80, 4, 82, 84, 83, 80, 47, 50, 46, 48, 32, 50, 48, 49, 32, 79,
        75, 13, 10, 67, 83, 101, 113, 58, 32, 79, 75, 13, 10, 67, 83, 101, 113, 58, 32, 64, 141,
        13, 10, 67, 132, 101, 48, 13, 13, 135, 116, 50, 135, 135, 135, 135,
    ] {
        if byte == b'@' {
            wire.extend_from_slice(cseq(&request).to_string().as_bytes());
        } else {
            wire.push(byte);
        }
    }
    let kinds = |pieces| match run(&wire, pieces).0 {
        Some(ProbeOutcome::V2 { .. }) => "v2",
        Some(ProbeOutcome::V1 { .. }) => "v1",
        Some(ProbeOutcome::NoAnswer(_)) => "none",
        _ => "undecided",
    };
    assert_eq!(kinds(1), kinds(wire.len()));
}

#[test]
fn what_is_read_up_to_the_callers_cap_is_still_read() {
    let (mut probe, request) = fresh();
    let cap = limits().transport.max_inbound_bytes;
    let other = cseq(&request) + 5;
    let head = format!("RTSP/2.0 200 OK\r\nCSeq: {other}\r\nContent-Length: ");
    let digits = 8;
    let tail = "\r\n\r\n";
    let body = cap - head.len() - digits - tail.len();
    let mut wire = format!("{head}{body:0digits$}{tail}").into_bytes();
    wire.resize(cap, b'x');
    for piece in wire.chunks(64 << 10) {
        probe.on_data(piece, start()).unwrap();
    }
    assert!(
        !probe.has_outcome(),
        "{} bytes are within the cap",
        wire.len()
    );
    probe.on_data(b"x", start()).unwrap();
    assert!(matches!(
        probe.take_outcome(),
        Some(ProbeOutcome::NoAnswer(NoAnswerReason::TooMuch))
    ));
}
