//! The version probe against answers written from RFC 7826 Appendix H.

use core::time::Duration;

use broadcast_core::stage::Instant;
use broadcast_net::connection::Action;
use rtsp_runtime::StatusCode;
use rtsp_runtime::v2::{
    Event, NoAnswerReason, Probe, ProbeConfig, ProbeError, ProbeEvent, ProbeOutcome, Security,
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
    );
    let mut probe = Probe::new(config, TIMEOUT, start()).unwrap();
    let Some(Action::Send(request)) = probe.poll(start()) else {
        panic!("the request");
    };
    assert!(probe.poll(start()).is_none());
    (probe, request.into_bytes())
}

fn fresh() -> (Probe, Vec<u8>) {
    probe_with(RESOURCE)
}

/// The probe's outcome as its one event, when it is there.
fn outcome(probe: &mut Probe) -> Option<ProbeOutcome> {
    match probe.next_event() {
        Some(ProbeEvent::Outcome(outcome)) => Some(*outcome),
        _ => None,
    }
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
        if let Some(outcome) = outcome(&mut probe) {
            return (Some(outcome), rest.flatten().copied().collect());
        }
    }
    (None, rest.flatten().copied().collect())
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
    }) = outcome(&mut probe)
    else {
        panic!("V2");
    };
    assert_eq!(options.status(), StatusCode::Ok);
    assert!(events.is_empty());
    assert_eq!(probe.next_deadline(), None);
    let next = client.options(None, &uri(RESOURCE), start()).unwrap();
    let Some(rtsp_runtime::v2::Action::Send(bytes)) = client.poll(start()) else {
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
            matches!(outcome(&mut probe), Some(ProbeOutcome::V2 { .. })),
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
    let Some(ProbeOutcome::V2 { mut client, .. }) = outcome(&mut probe) else {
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
    }) = outcome(&mut probe)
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
    assert!(matches!(outcome(&mut probe), Some(ProbeOutcome::V1 { .. })));

    let (mut probe, _) = fresh();
    probe
        .on_data(&answer("RTSP/2.0", "200 OK", None), start())
        .unwrap();
    assert!(outcome(&mut probe).is_none(), "noise, not an answer");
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
    assert!(outcome(&mut probe).is_none());
    probe
        .on_data(&answer("RTSP/2.0", "200 OK", Some(cseq(&request))), start())
        .unwrap();
    assert!(matches!(outcome(&mut probe), Some(ProbeOutcome::V2 { .. })));
}

#[test]
fn an_interim_answer_is_not_the_answer() {
    let (mut probe, request) = fresh();
    let first = cseq(&request);
    probe
        .on_data(&answer("RTSP/2.0", "100 Continue", Some(first)), start())
        .unwrap();
    assert!(outcome(&mut probe).is_none());
    probe
        .on_data(&answer("RTSP/2.0", "200 OK", Some(first)), start())
        .unwrap();
    assert!(matches!(outcome(&mut probe), Some(ProbeOutcome::V2 { .. })));
}

#[test]
fn silence_is_no_answer_at_the_timeout_and_the_connection_is_closed() {
    let (mut probe, _) = fresh();
    let due = start().checked_add(TIMEOUT).unwrap();
    probe.on_deadline(due.checked_sub(Duration::from_nanos(1)).unwrap());
    assert!(outcome(&mut probe).is_none());
    probe.on_deadline(due);
    assert!(matches!(
        outcome(&mut probe),
        Some(ProbeOutcome::NoAnswer(NoAnswerReason::TimedOut))
    ));
    assert_eq!(probe.poll(start()), Some(Action::Close));
    assert_eq!(probe.next_deadline(), None);
}

#[test]
fn a_connection_that_closes_after_the_probe_gave_up_is_not_closed_again() {
    let (mut probe, _) = fresh();
    probe.on_deadline(start().checked_add(TIMEOUT).unwrap());
    probe.on_closed(start());
    assert!(matches!(
        outcome(&mut probe),
        Some(ProbeOutcome::NoAnswer(NoAnswerReason::TimedOut))
    ));
    assert!(probe.poll(start()).is_none());
}

#[test]
fn a_connection_that_closes_is_no_answer_and_is_not_closed_again() {
    let (mut probe, _) = fresh();
    probe.on_closed(start());
    assert!(matches!(
        outcome(&mut probe),
        Some(ProbeOutcome::NoAnswer(NoAnswerReason::Closed))
    ));
    assert!(probe.poll(start()).is_none());
}

#[test]
fn a_flood_without_an_answer_is_cut_off_at_the_callers_cap() {
    let (mut probe, _) = fresh();
    let cap = limits().transport.max_inbound_bytes;
    let chunk = vec![b'x'; 4096];
    let mut sent = 0;
    let mut got = None;
    for _ in 0..100_000 {
        probe.on_data(&chunk, start()).unwrap();
        sent += chunk.len();
        assert!(
            sent <= cap + 4 * chunk.len().max(limits().transport.max_head_bytes),
            "{sent}"
        );
        got = outcome(&mut probe);
        if got.is_some() {
            break;
        }
    }
    let Some(ProbeOutcome::NoAnswer(reason)) = got else {
        panic!("no answer");
    };
    assert!(
        matches!(reason, NoAnswerReason::TooMuch | NoAnswerReason::Unreadable),
        "{reason}"
    );
    assert_eq!(probe.poll(start()), Some(Action::Close));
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
    assert!(outcome(&mut probe).is_some());
    assert!(outcome(&mut probe).is_none());
}

#[test]
fn a_probe_whose_outcome_was_taken_does_nothing_more() {
    let endings: [fn(&mut Probe, u32); 4] = [
        |probe, cseq| {
            let answer = answer("RTSP/1.0", "200 OK", Some(cseq));
            probe.on_data(&answer, start()).unwrap();
        },
        |probe, cseq| {
            let answer = answer("RTSP/2.0", "200 OK", Some(cseq));
            probe.on_data(&answer, start()).unwrap();
        },
        |probe, _| probe.on_closed(start()),
        |probe, _| probe.on_deadline(probe.next_deadline().unwrap()),
    ];
    for end in endings {
        let (mut probe, request) = fresh();
        let cseq = cseq(&request);
        end(&mut probe, cseq);
        assert!(outcome(&mut probe).is_some());
        while probe.poll(start()).is_some() {}
        for data in [
            answer("RTSP/1.0", "200 OK", Some(cseq)),
            answer("RTSP/2.0", "200 OK", Some(cseq)),
            vec![1; limits().transport.max_inbound_bytes + 1],
            Vec::new(),
        ] {
            let again = probe.on_data(&data, start());
            assert!(matches!(again, Err(ProbeError::Over)), "{again:?}");
        }
        probe.on_closed(start());
        probe.on_deadline(Instant::from_millis(u64::MAX / 4));
        assert!(outcome(&mut probe).is_none());
        assert!(probe.poll(start()).is_none());
        assert_eq!(probe.next_deadline(), None);
    }
}

/// What an answer with the CSeq of the probe (`@`) leads to, whole and a byte at a time.
fn verdict(wire: &str) -> &'static str {
    let (_, request) = fresh();
    let wire = wire.replace('@', &cseq(&request).to_string());
    let name = |outcome| match outcome {
        Some(ProbeOutcome::V2 { .. }) => "v2",
        Some(ProbeOutcome::V1 {
            cause: V1Cause::AnsweredInRtsp1,
            ..
        }) => "v1",
        Some(ProbeOutcome::V1 {
            cause: V1Cause::VersionNotSupported,
            ..
        }) => "505",
        Some(ProbeOutcome::NoAnswer(reason)) => reason.name(),
        _ => "undecided",
    };
    let whole = name(run(wire.as_bytes(), 1).0);
    let pieces = name(run(wire.as_bytes(), wire.len()).0);
    assert_eq!(whole, pieces, "{wire:?}");
    whole
}

#[test]
fn the_major_number_and_the_status_decide_in_every_version() {
    // §4.1: "leading zeros MUST be ignored", and the minor number is no other protocol. Appendix H: a
    // 505 or an answer in 1.0 means 1.0.
    for (line, want) in [
        ("RTSP/2.0 200 OK", "v2"),
        ("RTSP/2.1 200 OK", "v2"),
        ("RTSP/2.13 404 Not Found", "v2"),
        ("RTSP/02.0 200 OK", "v2"),
        ("RTSP/002.0100 301 Moved", "v2"),
        ("RTSP/2.13 505 Version", "505"),
        ("RTSP/02.0 505 Version", "505"),
        ("RTSP/3.0 505 Version", "505"),
        ("RTSP/12.3 505 Version", "505"),
        ("RTSP/1.0 505 Version", "v1"),
        ("RTSP/1.1 200 OK", "v1"),
        ("RTSP/01.0 400 Bad Request", "v1"),
        ("RTSP/3.0 200 OK", "unreadable"),
        ("RTSP/0.9 200 OK", "unreadable"),
        ("RTSP/3.0 100 Continue", "undecided"),
        ("RTSP/2.1 100 Continue", "undecided"),
        ("RTSP/1.0 100 Continue", "undecided"),
        ("RTSP/1.1 199 Interim", "undecided"),
    ] {
        assert_eq!(
            verdict(&format!("{line}\r\nCSeq: @\r\n\r\n")),
            want,
            "{line}"
        );
    }
}

#[test]
fn an_answer_without_a_cseq_counts_in_1_0_and_when_it_is_a_505() {
    for (line, want) in [
        ("RTSP/1.0 400 Bad Request", "v1"),
        ("RTSP/2.0 505 Version", "505"),
        ("RTSP/3.0 505 Version", "505"),
        ("RTSP/2.0 200 OK", "undecided"),
        ("RTSP/3.0 200 OK", "undecided"),
        ("RTSP/1.0 100 Continue", "undecided"),
    ] {
        assert_eq!(verdict(&format!("{line}\r\n\r\n")), want, "{line}");
        let other = verdict(&format!("{line}\r\nCSeq: 77\r\n\r\n"));
        assert_eq!(other, "undecided", "{line}: of another request");
    }
}

#[test]
fn an_interim_answer_in_1_0_is_waited_out_and_the_final_one_is_not_left_over() {
    let (mut probe, request) = fresh();
    let cseq = cseq(&request);
    let mut wire = answer("RTSP/1.0", "100 Continue", Some(cseq));
    wire.extend(answer("RTSP/1.0", "404 Not Found", Some(cseq)));
    wire.extend_from_slice(b"rest");
    probe.on_data(&wire, start()).unwrap();
    let Some(ProbeOutcome::V1 {
        status, leftover, ..
    }) = outcome(&mut probe)
    else {
        panic!("V1");
    };
    assert_eq!(status, StatusCode::NotFound);
    assert_eq!(leftover, b"rest");
}

#[test]
fn what_came_before_an_answer_in_2_0_is_told_in_order_and_later_answers_in_2_x_are_read() {
    let (mut probe, request) = fresh();
    let first = cseq(&request);
    let mut wire = b"$\x04\x00\x01a$\x05\x00\x01b".to_vec();
    wire.extend(answer("RTSP/2.4", "200 OK", Some(first)));
    probe.on_data(&wire, start()).unwrap();
    let Some(ProbeOutcome::V2 {
        mut client, events, ..
    }) = outcome(&mut probe)
    else {
        panic!("V2");
    };
    let channels: Vec<_> = events
        .iter()
        .map(|event| match event {
            Event::Media { frame, .. } => frame.channel,
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(channels, [4, 5]);
    client.options(None, &uri(RESOURCE), start()).unwrap();
    client
        .on_data(&answer("RTSP/2.7", "200 OK", Some(first + 1)), start())
        .unwrap();
    assert!(matches!(client.next_event(), Some(Event::Response { .. })));
}

#[test]
fn an_answer_within_the_cap_is_found_and_one_behind_it_is_too_much_however_they_are_cut() {
    let cap = limits().transport.max_inbound_bytes;
    let (_, request) = fresh();
    let answer = answer("RTSP/1.0", "200 OK", Some(cseq(&request)));
    let frame = [&b"$\x00\xff\xfc"[..], &vec![0; 0xfffc][..]].concat();
    for (over, want) in [(0, true), (1, false)] {
        let ahead = cap - answer.len() + over;
        let mut wire = frame.repeat(ahead / frame.len());
        wire.extend(vec![b'\n'; ahead - wire.len()]);
        wire.extend_from_slice(&answer);
        wire.extend_from_slice(b"behind");
        for pieces in [1, 2, 301] {
            let (outcome, rest) = run(&wire, pieces);
            match outcome {
                Some(ProbeOutcome::V1 { leftover, .. }) if want => {
                    assert_eq!([leftover, rest].concat(), b"behind", "{pieces}");
                }
                Some(ProbeOutcome::NoAnswer(NoAnswerReason::TooMuch)) if !want => {}
                other => panic!("{over} over in {pieces} pieces: {other:?}"),
            }
        }
    }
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
        probe.next_event().is_none(),
        "{} bytes are within the cap",
        wire.len()
    );
    probe.on_data(b"x", start()).unwrap();
    assert!(matches!(
        outcome(&mut probe),
        Some(ProbeOutcome::NoAnswer(NoAnswerReason::TooMuch))
    ));
}

/// The bytes `cargo fuzz` found (`rtsp2_router`): the client does not take a message with the status
/// 000 for an answer, so the probe must not either.
#[test]
fn a_message_without_a_status_code_is_not_the_answer_and_the_next_one_is() {
    for version in ["1.0", "2.0"] {
        let wire =
            format!("RTSP/{version} 000 OK\r\nCSeq: @\r\n\r\nRTSP/2.0 418 OK\r\nCSeq: @\r\n\r\n");
        assert_eq!(verdict(&wire), "v2", "{version}");
        let alone = format!("RTSP/{version} 000 OK\r\nCSeq: @\r\n\r\n");
        assert_eq!(verdict(&alone), "undecided", "{version}");
    }
}

#[test]
fn what_is_left_over_is_right_when_the_head_was_written_anew() {
    let (_, request) = fresh();
    let cseq = cseq(&request);
    for (version, end) in [
        ("01.000000", "\r\n"),
        ("1.0", "\n"),
        ("001.000000", "\n"),
        ("2.000000", "\r\n"),
    ] {
        let status = if version.starts_with('2') { 505 } else { 200 };
        let head = [
            format!("RTSP/{version} {status} OK"),
            format!("CSeq: {cseq}"),
            "Content-Length: 4".to_owned(),
        ]
        .map(|line| line + end)
        .concat();
        let wire = format!("{head}{end}bodyrest");
        for pieces in [1, 2, 3, wire.len()] {
            let (outcome, rest) = run(wire.as_bytes(), pieces);
            let Some(ProbeOutcome::V1 { leftover, .. }) = outcome else {
                panic!("{wire:?} in {pieces}: {outcome:?}");
            };
            assert_eq!([leftover, rest].concat(), b"rest", "{wire:?} in {pieces}");
        }
    }
}
