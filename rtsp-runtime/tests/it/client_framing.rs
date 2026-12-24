//! What a 1.0 client yields does not depend on where a TCP read ended (#5146).

use broadcast_core::damage::DamageKind;
use rtsp_runtime::{ClientEvent, ClientSession, RtspClientConfig, RtspLimits};

const PENDING: u32 = 40;
const SMALL_HEAD: usize = 256;
const ROUNDS: u32 = 400;

fn session_with(limits: RtspLimits) -> ClientSession {
    let mut session = ClientSession::new(RtspClientConfig::new(limits)).expect("a session");
    for _ in 0..PENDING {
        session.options("rtsp://h/s").expect("a request");
    }
    session
}

fn session() -> ClientSession {
    session_with(crate::support::limits())
}

fn response(cseq: u32, term: &str) -> Vec<u8> {
    format!("RTSP/1.0 200 OK{term}CSeq: {cseq}{term}{term}").into_bytes()
}

fn request(method: &str, cseq: u32) -> Vec<u8> {
    format!("{method} rtsp://h/s RTSP/1.0\r\nCSeq: {cseq}\r\n\r\n").into_bytes()
}

fn frame(channel: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = vec![b'$', channel];
    out.extend_from_slice(&u16::try_from(payload.len()).expect("fits").to_be_bytes());
    out.extend_from_slice(payload);
    out
}

fn no_length(line: &str) -> String {
    match line.split_once("at_least: ") {
        Some((head, tail)) => format!(
            "{head}at_least: N{}",
            tail.trim_start_matches(|c: char| c.is_ascii_digit())
        ),
        None => line.to_string(),
    }
}

/// The events of `wire` fed in pieces cut at `cuts`; adjacent junk reports are one range, since
/// a run of junk met in two reads is reported in two.
fn events(wire: &[u8], cuts: &[usize], limits: RtspLimits) -> Vec<String> {
    let mut session = session_with(limits);
    let mut lines: Vec<String> = Vec::new();
    let mut ranges: Vec<Option<(u64, u64)>> = Vec::new();
    let mut from = 0;
    for &to in cuts.iter().chain(std::iter::once(&wire.len())) {
        let outcome = session.handle_data(&wire[from..to]);
        from = to;
        for event in outcome.events {
            let (line, range) = match event {
                ClientEvent::Damage(d) => {
                    let range = d
                        .location()
                        .byte_range()
                        .map(|r| (r.offset(), r.len()))
                        .filter(|_| d.kind() == DamageKind::Resynchronised);
                    (format!("damage {:?} {}", d.kind(), d.what()), range)
                }
                ClientEvent::MediaData { channel, data } => {
                    (format!("media {channel} {data:?}"), None)
                }
                other => (format!("{other:?}"), None),
            };
            match (range, ranges.last().copied().flatten()) {
                (Some((offset, len)), Some((last, last_len))) if last + last_len == offset => {
                    let merged = (last, last_len + len);
                    *ranges.last_mut().expect("a previous range") = Some(merged);
                    *lines.last_mut().expect("a previous line") =
                        format!("{line} {}+{}", merged.0, merged.1);
                }
                (Some((offset, len)), _) => {
                    lines.push(format!("{line} {offset}+{len}"));
                    ranges.push(Some((offset, len)));
                }
                (None, _) => {
                    lines.push(line);
                    ranges.push(None);
                }
            }
        }
        if let Some(error) = outcome.error {
            lines.push(no_length(&format!("error {error:?}")));
            ranges.push(None);
            break;
        }
    }
    lines
}

fn whole(wire: &[u8]) -> Vec<String> {
    events(wire, &[], crate::support::limits())
}

fn every_split_agrees(wire: &[u8], limits: impl Fn() -> RtspLimits) -> Vec<String> {
    let reference = events(wire, &[], limits());
    for cut in 1..wire.len() {
        assert_eq!(
            events(wire, &[cut], limits()),
            reference,
            "cut at {cut} of {}",
            wire.len()
        );
    }
    let bytewise: Vec<usize> = (1..wire.len()).collect();
    assert_eq!(events(wire, &bytewise, limits()), reference, "byte by byte");
    reference
}

fn is_damage(line: &str) -> bool {
    line.starts_with("damage ")
}

fn small() -> RtspLimits {
    crate::support::limits().with_max_head_bytes(SMALL_HEAD)
}

#[test]
fn a_server_request_with_an_underscore_method_is_never_junk_wherever_it_is_cut() {
    for method in [
        "GET_PARAMETER",
        "SET_PARAMETER",
        "PLAY_NOTIFY",
        "X-VENDOR.1~",
    ] {
        let mut wire = request(method, 9);
        wire.extend_from_slice(&response(1, "\r\n"));
        let lines = every_split_agrees(&wire, crate::support::limits);
        assert!(
            !lines.iter().any(|l| is_damage(l)),
            "{method}: nothing is dropped as junk: {lines:?}"
        );
        assert!(lines.iter().any(|l| l.starts_with("Response")), "{method}");
    }
}

#[test]
fn junk_with_no_dollar_after_it_does_not_discard_the_messages_behind_it() {
    let mut wire = b"\x00\x01zz\xff".to_vec();
    wire.extend_from_slice(&response(1, "\r\n"));
    wire.extend_from_slice(b"\x02");
    wire.extend_from_slice(&response(2, "\r\n"));
    let lines = every_split_agrees(&wire, crate::support::limits);
    assert_eq!(
        lines.iter().filter(|l| l.starts_with("Response")).count(),
        2,
        "{lines:?}"
    );
    assert_eq!(lines.iter().filter(|l| is_damage(l)).count(), 2);
    assert!(lines[0].ends_with(" 0+5"), "{lines:?}");
}

#[test]
fn bytes_that_only_look_like_a_start_line_do_not_make_a_message() {
    for junk in [
        &b"GARBAGE\r\n\r\n"[..],
        b"A B C RTSP/1.0 200 OK\r\n\r\n",
        b"\x80\x01GET is not a start line\r\nCSeq: 1\r\n\r\n",
    ] {
        let mut wire = junk.to_vec();
        wire.extend_from_slice(&response(1, "\r\n"));
        let lines = every_split_agrees(&wire, crate::support::limits);
        assert_eq!(
            lines.iter().filter(|l| l.starts_with("Response")).count(),
            1,
            "{:?}: only the real response: {lines:?}",
            String::from_utf8_lossy(junk)
        );
        assert!(
            lines.iter().any(|l| is_damage(l)),
            "{:?} is reported",
            String::from_utf8_lossy(junk)
        );
    }
}

#[test]
fn a_status_line_glued_to_junk_is_found() {
    let mut wire = b"xx!!".to_vec();
    wire.extend_from_slice(&response(1, "\r\n"));
    let lines = every_split_agrees(&wire, crate::support::limits);
    assert!(lines.iter().any(|l| l.starts_with("Response")), "{lines:?}");
}

#[test]
fn blank_lines_between_messages_are_not_junk() {
    let mut wire = b"\r\n".to_vec();
    wire.extend_from_slice(&response(1, "\r\n"));
    wire.extend_from_slice(b"\r\n\r\n");
    wire.extend_from_slice(&frame(0, b"x"));
    wire.extend_from_slice(b"\n");
    wire.extend_from_slice(&response(2, "\r\n"));
    wire.extend_from_slice(b"\r\n");
    let lines = every_split_agrees(&wire, crate::support::limits);
    assert!(!lines.iter().any(|l| is_damage(l)), "{lines:?}");
    assert_eq!(lines.len(), 3, "{lines:?}");
}

#[test]
fn damage_offsets_count_received_bytes_after_a_bare_lf_head() {
    let mut wire = response(1, "\n");
    wire.extend_from_slice(&response(2, "\r"));
    let junk_at = wire.len() as u64;
    wire.extend_from_slice(b"\x01\x02\x03");
    wire.extend_from_slice(&frame(0, b"x"));
    wire.extend_from_slice(&response(3, "\n"));
    let second_at = wire.len() as u64;
    wire.extend_from_slice(b"\x04");
    wire.extend_from_slice(&frame(1, b"y"));
    let lines = every_split_agrees(&wire, crate::support::limits);
    let junk: Vec<&String> = lines.iter().filter(|l| is_damage(l)).collect();
    assert_eq!(junk.len(), 2, "{lines:?}");
    assert!(junk[0].ends_with(&format!(" {junk_at}+3")), "{junk:?}");
    assert!(junk[1].ends_with(&format!(" {second_at}+1")), "{junk:?}");
}

#[test]
fn junk_longer_than_a_head_is_a_framing_error_however_it_arrives() {
    for junk in [vec![0x01u8; 300], vec![b'j'; 300], b"a b ".repeat(100)] {
        let mut wire = response(1, "\r\n");
        wire.extend_from_slice(&junk);
        let lines = events(&wire, &[], small());
        let last = lines.last().expect("an event");
        assert!(last.contains("HeaderUnterminated"), "{lines:?}");
        let bytewise: Vec<usize> = (1..wire.len()).collect();
        for cuts in [vec![29], vec![150], bytewise] {
            let split: Vec<String> = events(&wire, &cuts, small())
                .into_iter()
                .filter(|l| !is_damage(l))
                .collect();
            let unsplit: Vec<String> = lines.iter().filter(|l| !is_damage(l)).cloned().collect();
            assert_eq!(
                split, unsplit,
                "the error is the same however the junk arrives"
            );
        }
    }
}

#[test]
fn junk_just_under_a_head_is_survived() {
    let mut wire = vec![0x01u8; SMALL_HEAD - 1];
    wire.extend_from_slice(&response(1, "\r\n"));
    let lines = every_split_agrees(&wire, small);
    assert!(lines.iter().any(|l| l.starts_with("Response")), "{lines:?}");
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next() % u64::try_from(n).expect("fits")).expect("fits")
    }
}

const METHODS: [&str; 6] = [
    "GET_PARAMETER",
    "SET_PARAMETER",
    "PLAY_NOTIFY",
    "ANNOUNCE",
    "REDIRECT",
    "X_Y-Z",
];
const TERMS: [&str; 3] = ["\r\n", "\n", "\r"];
const JUNK_ALPHABET: &[u8] = b"AB c\r\n\x00\xffRTSP/1.0 200 a_$.";

fn random_stream(rng: &mut Rng) -> Vec<u8> {
    let mut wire = Vec::new();
    for _ in 0..=rng.below(8) {
        let cseq =
            u32::try_from(rng.below(usize::try_from(PENDING).expect("fits")) + 1).expect("fits");
        match rng.below(6) {
            0 => wire.extend_from_slice(&response(cseq, TERMS[rng.below(TERMS.len())])),
            1 => wire.extend_from_slice(&request(METHODS[rng.below(METHODS.len())], cseq)),
            2 => {
                let payload: Vec<u8> = (0..rng.below(40)).map(|_| rng.below(256) as u8).collect();
                wire.extend_from_slice(&frame(rng.below(4) as u8, &payload));
            }
            3 => wire.extend_from_slice(&b"\r\n".repeat(rng.below(3) + 1)),
            4 => {
                let body = vec![b'b'; rng.below(30)];
                let mut head = format!(
                    "RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\nContent-Length: {}\r\n\r\n",
                    body.len()
                )
                .into_bytes();
                head.extend_from_slice(&body);
                wire.extend_from_slice(&head);
            }
            _ => {
                for _ in 0..=rng.below(12) {
                    wire.push(JUNK_ALPHABET[rng.below(JUNK_ALPHABET.len())]);
                }
            }
        }
    }
    wire
}

#[test]
fn random_streams_give_the_same_events_split_anywhere() {
    let mut rng = Rng(0x5146_5146_dead_beef);
    for round in 0..ROUNDS {
        let wire = random_stream(&mut rng);
        let reference = events(&wire, &[], crate::support::limits());
        let mut cuts: Vec<usize> = (0..=rng.below(6))
            .map(|_| rng.below(wire.len().max(1)))
            .filter(|c| *c > 0)
            .collect();
        cuts.sort_unstable();
        cuts.dedup();
        assert_eq!(
            events(&wire, &cuts, crate::support::limits()),
            reference,
            "round {round}, cuts {cuts:?}, wire {wire:?}"
        );
        let bytewise: Vec<usize> = (1..wire.len()).collect();
        assert_eq!(
            events(&wire, &bytewise, crate::support::limits()),
            reference,
            "round {round} byte by byte, wire {wire:?}"
        );
    }
}

#[test]
fn a_clean_stream_still_reports_nothing() {
    let mut wire = response(1, "\r\n");
    wire.extend_from_slice(&frame(0, b"abc"));
    wire.extend_from_slice(&response(2, "\r\n"));
    assert_eq!(
        whole(&wire).iter().filter(|l| is_damage(l)).count(),
        0,
        "{:?}",
        whole(&wire)
    );
    let _ = session();
}

#[test]
fn a_malformed_status_line_is_a_framing_failure_not_junk() {
    let wire = b"RTSP/9 nonsense\r\n\r\n";
    let lines = every_split_agrees(wire, crate::support::limits);
    assert!(
        lines
            .last()
            .is_some_and(|l| l.starts_with("error MessageParse")),
        "{lines:?}"
    );
}

#[test]
fn a_malformed_status_line_behind_junk_is_more_junk() {
    for bad in [
        "RTSP/9 nonsense\r\n",
        "RTSP/1.0 20x\r\n",
        "RTSP/.0 200 OK\r\n",
        "RTSP/1. 200 OK\r\n",
        "RTSP/x",
    ] {
        let mut wire = vec![0x00, 0xFF];
        wire.extend_from_slice(bad.as_bytes());
        wire.extend(frame(2, b"media"));
        wire.extend(response(1, "\r\n"));
        let lines = every_split_agrees(&wire, crate::support::limits);
        assert!(
            !lines.iter().any(|l| l.starts_with("error")),
            "{bad:?}: {lines:?}"
        );
        assert_eq!(
            lines.iter().filter(|l| !is_damage(l)).count(),
            2,
            "the frame and the response both arrive after {bad:?}: {lines:?}"
        );
    }
}

#[test]
fn a_request_line_needs_a_uri_and_single_spaces() {
    let wire = b"GET  RTSP/1.0\r\n\r\n";
    let lines = every_split_agrees(wire, crate::support::limits);
    assert_eq!(lines.len(), 1, "one run of junk, nothing else: {lines:?}");
    assert!(
        is_damage(&lines[0]) && lines[0].ends_with(&format!(" 0+{}", wire.len())),
        "the whole line is junk: {lines:?}"
    );
}
