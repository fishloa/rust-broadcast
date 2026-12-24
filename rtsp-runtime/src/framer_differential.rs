//! Differential pin of the inbound framing: the events the client core and the server codec
//! produce for a byte stream, whole and split at every offset, recorded from the loops that
//! existed before the shared framer and compared with whatever replaced them.

use std::fmt::Write as _;

use bytes::BytesMut;
use tokio_util::codec::Decoder;

use crate::client::ClientEvent;
use crate::codec::{ServerCodec, ServerFrame};
use crate::limits::RtspLimits;

const GOLDEN: &str = "golden/rtsp/framer-differential.golden";
const SMALL_HEAD: usize = 256;
const SMALL_MESSAGE: usize = 1024;
const SMALL_INBOUND: usize = 2048;
const PENDING_REQUESTS: u32 = 8;
const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0100_0000_01b3;

#[derive(Clone, Copy)]
enum Term {
    Crlf,
    Lf,
    Cr,
}

impl Term {
    fn bytes(self) -> &'static [u8] {
        match self {
            Term::Crlf => b"\r\n",
            Term::Lf => b"\n",
            Term::Cr => b"\r",
        }
    }
}

#[derive(Clone, Copy)]
enum Kind {
    Response,
    Request,
}

fn message(kind: Kind, cseq: u32, body: &[u8], term: Term) -> Vec<u8> {
    let t = term.bytes();
    let mut out = Vec::new();
    match kind {
        Kind::Response => out.extend_from_slice(b"RTSP/1.0 200 OK"),
        Kind::Request => out.extend_from_slice(b"ANNOUNCE rtsp://h/s RTSP/1.0"),
    }
    out.extend_from_slice(t);
    out.extend_from_slice(format!("CSeq: {cseq}").as_bytes());
    out.extend_from_slice(t);
    if !body.is_empty() {
        out.extend_from_slice(format!("Content-Length: {}", body.len()).as_bytes());
        out.extend_from_slice(t);
    }
    out.extend_from_slice(t);
    out.extend_from_slice(body);
    out
}

fn frame(channel: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = vec![0x24, channel];
    out.extend_from_slice(&u16::try_from(payload.len()).expect("fits").to_be_bytes());
    out.extend_from_slice(payload);
    out
}

fn cat(parts: &[&[u8]]) -> Vec<u8> {
    parts.concat()
}

struct Case {
    name: String,
    bytes: Vec<u8>,
    small: bool,
}

fn builtin(kind: Kind) -> Vec<Case> {
    let m = |c, body: &[u8], t| message(kind, c, body, t);
    let body100: Vec<u8> = (0..100u8).collect();
    let big_frame: Vec<u8> = (0..=255u8).cycle().take(300).collect();
    let case = |name: &str, bytes: Vec<u8>, small: bool| Case {
        name: name.to_string(),
        bytes,
        small,
    };
    let huge_len = match kind {
        Kind::Response => b"RTSP/1.0 200 OK\r\nCSeq: 1\r\nContent-Length: 5000\r\n\r\n".to_vec(),
        Kind::Request => {
            b"ANNOUNCE rtsp://h/s RTSP/1.0\r\nCSeq: 1\r\nContent-Length: 5000\r\n\r\n".to_vec()
        }
    };
    let start = match kind {
        Kind::Response => &b"RTSP/1.0 200 OK\r\n"[..],
        Kind::Request => &b"ANNOUNCE rtsp://h/s RTSP/1.0\r\n"[..],
    };
    let long_header = [start, &b"X-Pad: "[..], &[b'a'; 400][..], &b"\r\n\r\n"[..]].concat();
    let unterminated = [start, &[b'A'; 300][..]].concat();
    let many_lines = [start, &b"X-A: b\r\n".repeat(60)[..]].concat();
    vec![
        case(
            "messages-frames",
            cat(&[
                &m(1, b"", Term::Crlf),
                &frame(0, b"rtp-0"),
                &m(2, &body100, Term::Crlf),
                &frame(1, b"rtcp"),
                &m(3, b"", Term::Lf),
                &m(4, b"", Term::Crlf),
                &m(5, &body100, Term::Crlf),
                &frame(2, b""),
            ]),
            false,
        ),
        case(
            "bare-lf-and-cr-heads",
            cat(&[
                &m(1, b"", Term::Lf),
                &m(2, &body100, Term::Lf),
                &m(3, b"", Term::Cr),
                &m(4, b"", Term::Crlf),
                &frame(0, b"x"),
                &m(5, b"", Term::Lf),
            ]),
            false,
        ),
        case(
            "garbage-between-frames",
            cat(&[
                &m(1, b"", Term::Crlf),
                b"junk bytes here",
                &frame(0, b"after-junk"),
                b"\x00\x01\x02\xff",
                &frame(1, b"again"),
                &m(2, b"", Term::Crlf),
            ]),
            false,
        ),
        case(
            "garbage-then-message",
            cat(&[b"xx!!", &m(1, b"", Term::Crlf), &m(2, b"", Term::Crlf)]),
            false,
        ),
        case(
            "garbage-to-the-end",
            cat(&[&m(1, b"", Term::Crlf), b"trailing junk with no frame"]),
            false,
        ),
        case(
            "leading-blank-lines",
            cat(&[
                b"\r\n\r\n\n",
                &m(1, b"", Term::Crlf),
                b"\r\n",
                &m(2, b"", Term::Crlf),
            ]),
            false,
        ),
        case(
            "frame-header-only",
            cat(&[&m(1, b"", Term::Crlf), &[0x24, 3, 0x01, 0x00]]),
            false,
        ),
        case("big-frame-small-limits", frame(4, &big_frame), true),
        case("head-over-cap-terminated", long_header, true),
        case("head-over-cap-unterminated", unterminated, true),
        case("many-header-lines-over-cap", many_lines, true),
        case("content-length-over-message-cap", huge_len, true),
        case(
            "body-then-message-small-limits",
            cat(&[&m(1, &body100, Term::Crlf), &m(2, b"", Term::Crlf)]),
            true,
        ),
        case(
            "junk-run-over-head-cap",
            cat(&[&m(1, b"", Term::Crlf), &[b'j'; 300][..]]),
            true,
        ),
    ]
}

fn golden_text(name: &str) -> String {
    let path = test_fixtures::path(&format!("golden/rtsp/{name}"));
    std::fs::read_to_string(path).expect("a committed golden")
}

fn golden_messages() -> Vec<Case> {
    let mut cases = Vec::new();
    let transcript = golden_text("session-transcript.golden");
    for (label, marker) in [("responses", " response ---"), ("requests", " request ---")] {
        let mut stream = Vec::new();
        let mut take = false;
        for line in transcript.split_inclusive('\n') {
            if line.starts_with("--- ") {
                take = line.trim_end().ends_with(marker.trim_start());
                continue;
            }
            if take {
                stream.extend_from_slice(line.as_bytes());
            }
        }
        cases.push(Case {
            name: format!("golden-session-transcript-{label}"),
            bytes: stream,
            small: false,
        });
    }
    for name in [
        "push-wire.golden",
        "pull-broadcast-client.txt",
        "pull-multimux.txt",
    ] {
        let text = golden_text(name);
        let wire = text.split("\nSAMPLES").next().unwrap_or_default();
        let mut stream = Vec::new();
        for block in wire.split("\n===\n") {
            stream.extend_from_slice(block.as_bytes());
            if !block.contains("\n\n") {
                stream.extend_from_slice(b"\n\n");
            }
        }
        cases.push(Case {
            name: format!("golden-{name}"),
            bytes: stream,
            small: false,
        });
    }
    cases
}

fn limits(small: bool) -> RtspLimits {
    let mut l = crate::test_support::limits();
    if small {
        l.max_head_bytes = SMALL_HEAD;
        l.max_message_bytes = SMALL_MESSAGE;
        l.max_inbound_bytes = SMALL_INBOUND;
    }
    l
}

fn escape(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{}", std::ascii::escape_default(*b));
        s
    })
}

fn client_run(bytes: &[u8], cuts: &[usize], small: bool) -> Vec<String> {
    let mut session =
        crate::client::ClientSession::new(crate::config::RtspClientConfig::new(limits(small)))
            .expect("a session");
    for _ in 0..PENDING_REQUESTS {
        session.options("rtsp://h/s").expect("a request");
    }
    let mut lines: Vec<String> = Vec::new();
    let mut from = 0;
    for &to in cuts.iter().chain(std::iter::once(&bytes.len())) {
        let outcome = session.handle_data(&bytes[from..to]);
        from = to;
        for event in outcome.events {
            lines.push(match event {
                ClientEvent::Damage(d) => {
                    let range = d.location().byte_range();
                    format!(
                        "damage {:?} {} {:?}",
                        d.kind(),
                        d.what(),
                        range.map(|r| (r.offset(), r.len()))
                    )
                }
                ClientEvent::MediaData { channel, data } => {
                    format!("media {channel} {}", escape(&data))
                }
                other => format!("{other:?}"),
            });
        }
        if let Some(error) = outcome.error {
            lines.push(format!("error {error:?}"));
            break;
        }
    }
    lines
}

fn server_run(bytes: &[u8], cuts: &[usize], small: bool) -> Vec<String> {
    let mut codec = ServerCodec::new(limits(small));
    let mut buf = BytesMut::new();
    let mut lines = Vec::new();
    let mut from = 0;
    for &to in cuts.iter().chain(std::iter::once(&bytes.len())) {
        buf.extend_from_slice(&bytes[from..to]);
        from = to;
        loop {
            match codec.decode(&mut buf) {
                Ok(Some(ServerFrame::Request(r))) => lines.push(format!("request {}", escape(&r))),
                Ok(Some(ServerFrame::Media { channel, data })) => {
                    lines.push(format!("media {channel} {}", escape(&data)));
                }
                Ok(None) => break,
                Err(error) => {
                    lines.push(format!("error {error:?}"));
                    return lines;
                }
            }
        }
    }
    lines
}

fn without_buffered_length(line: String) -> String {
    match line.split_once("at_least: ") {
        Some((head, tail)) => {
            let rest = tail.trim_start_matches(|c: char| c.is_ascii_digit());
            format!("{head}at_least: N{rest}")
        }
        None => line,
    }
}

fn coalesce(lines: Vec<String>) -> Vec<String> {
    let lines = lines
        .into_iter()
        .map(without_buffered_length)
        .collect::<Vec<_>>();
    let mut out: Vec<String> = Vec::new();
    let mut last: Option<(u64, u64)> = None;
    for line in lines {
        let range = line
            .strip_prefix("damage Resynchronised RTSP interleaved junk Some((")
            .and_then(|r| r.strip_suffix("))"))
            .and_then(|r| r.split_once(", "))
            .and_then(|(o, l)| Some((o.parse::<u64>().ok()?, l.parse::<u64>().ok()?)));
        match (range, last) {
            (Some((o, l)), Some((lo, ll))) if lo + ll == o => {
                last = Some((lo, ll + l));
                if let Some(prev) = out.last_mut() {
                    *prev = format!(
                        "damage Resynchronised RTSP interleaved junk Some(({lo}, {}))",
                        ll + l
                    );
                }
            }
            (Some(r), _) => {
                last = Some(r);
                out.push(line);
            }
            (None, _) => {
                last = None;
                out.push(line);
            }
        }
    }
    out
}

fn fnv(digest: u64, text: &str) -> u64 {
    text.bytes()
        .chain(std::iter::once(b'\n'))
        .fold(digest, |d, b| (d ^ u64::from(b)).wrapping_mul(FNV_PRIME))
}

type Run = fn(&[u8], &[usize], bool) -> Vec<String>;

struct Outcome {
    record: String,
    split_mismatch: Vec<usize>,
}

/// The old client reports a run of bytes that is not a start line as junk, and what counts as
/// junk depends on where a read ended: a start line cut inside its method (`GET_` of
/// `GET_PARAMETER`) is junk, and a stream with no `$` left in it is discarded whole, messages
/// included. The server has no such step. Each is pinned by its recorded events, not by
/// split-invariance.
const CLIENT_CHUNK_DEPENDENT: [&str; 4] = [
    "garbage-then-message",
    "leading-blank-lines",
    "junk-run-over-head-cap",
    "golden-session-transcript-requests",
];

fn replay(label: &str, case: &Case, run: Run) -> Outcome {
    let whole = run(&case.bytes, &[], case.small);
    let mut digest = FNV_OFFSET;
    let mut split_mismatch = Vec::new();
    let reference = coalesce(whole.clone());
    for cut in 1..case.bytes.len() {
        let split = run(&case.bytes, &[cut], case.small);
        digest = split.iter().fold(digest, |d, l| fnv(d, l));
        if coalesce(split) != reference {
            split_mismatch.push(cut);
        }
    }
    let bytewise: Vec<usize> = (1..case.bytes.len()).collect();
    let one_at_a_time = run(&case.bytes, &bytewise, case.small);
    digest = one_at_a_time.iter().fold(digest, |d, l| fnv(d, l));
    if coalesce(one_at_a_time) != reference {
        split_mismatch.push(0);
    }
    let mut record = format!("== {label} {}\n", case.name);
    for line in &whole {
        record.push_str(line);
        record.push('\n');
    }
    let _ = writeln!(record, "splits {digest:016x}");
    Outcome {
        record,
        split_mismatch,
    }
}

fn everything() -> (String, Vec<String>) {
    let mut record = String::new();
    let mut mismatches = Vec::new();
    for (label, kind, run) in [
        ("client", Kind::Response, client_run as Run),
        ("server", Kind::Request, server_run as Run),
    ] {
        let mut cases = builtin(kind);
        cases.extend(golden_messages());
        for case in &cases {
            let outcome = replay(label, case, run);
            record.push_str(&outcome.record);
            let known = label == "client" && CLIENT_CHUNK_DEPENDENT.contains(&case.name.as_str());
            if known {
                assert!(
                    !outcome.split_mismatch.is_empty(),
                    "{} is no longer chunk dependent: drop it from the list",
                    case.name
                );
            } else if !outcome.split_mismatch.is_empty() {
                mismatches.push(format!(
                    "{label} {}: {} splits differ from the unsplit run, first at {:?}",
                    case.name,
                    outcome.split_mismatch.len(),
                    outcome.split_mismatch.first()
                ));
            }
        }
    }
    (record, mismatches)
}

#[test]
fn framing_matches_the_recorded_behaviour_of_the_old_loops() {
    let (record, _) = everything();
    let path = test_fixtures::path(GOLDEN);
    if std::env::var_os("GOLDEN_UPDATE").is_some() {
        std::fs::write(&path, &record).expect("write golden");
        return;
    }
    let want = std::fs::read_to_string(&path).expect("read the recorded behaviour");
    assert_eq!(record, want, "framing differs from the old behaviour");
}

#[test]
fn every_split_gives_the_unsplit_events() {
    let (_, mismatches) = everything();
    assert!(mismatches.is_empty(), "{mismatches:#?}");
}
