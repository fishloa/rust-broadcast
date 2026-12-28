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

fn request(method: &str, cseq: u32) -> Vec<u8> {
    format!("{method} rtsp://h/s RTSP/1.0\r\nCSeq: {cseq}\r\n\r\n").into_bytes()
}

/// Streams only a client reads: what a server sends it that is not a response, and the junk
/// it resynchronises over.
fn client_only() -> Vec<Case> {
    let response = |c, t| message(Kind::Response, c, b"", t);
    let case = |name: &str, bytes: Vec<u8>| Case {
        name: name.to_string(),
        bytes,
        small: false,
    };
    vec![
        case(
            "server-requests-with-token-methods",
            cat(&[
                &request("GET_PARAMETER", 1),
                &request("SET_PARAMETER", 2),
                &request("PLAY_NOTIFY", 3),
                &request("X-VENDOR.1~", 4),
                &response(1, Term::Crlf),
            ]),
        ),
        case(
            "junk-without-dollar-then-messages",
            cat(&[
                b"\x00\x01zz\xff",
                &response(1, Term::Crlf),
                b"\x02",
                &request("GET_PARAMETER", 5),
            ]),
        ),
        case(
            "binary-junk-is-not-a-message",
            cat(&[
                b"\x80\x01GET is not a start line\r\nCSeq: 1\r\n\r\n",
                b"A B RTSP/1.0 200 OK\r\n\r\n",
                b"GARBAGE\r\n\r\n",
                &response(2, Term::Crlf),
            ]),
        ),
        case(
            "bare-lf-head-then-junk-offsets",
            cat(&[
                &response(1, Term::Lf),
                &response(2, Term::Cr),
                b"\x01\x02\x03",
                &frame(0, b"x"),
                &response(3, Term::Lf),
                b"\x04",
                &frame(1, b"y"),
            ]),
        ),
        case(
            "blank-lines-between-messages",
            cat(&[
                b"\r\n",
                &response(1, Term::Crlf),
                b"\r\n\r\n",
                &frame(0, b"x"),
                b"\n",
                &response(2, Term::Crlf),
                b"\r\n",
            ]),
        ),
        case(
            "junk-then-blank-lines-then-message",
            cat(&[b"\x01\x02\r\n\r\n", &response(1, Term::Crlf)]),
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
                // The loops this was recorded from dropped the server's requests.
                ClientEvent::ServerRequest { .. } => continue,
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

/// An error says how many bytes were held, and that is as many as the last read brought.
fn without_buffered_length(line: String) -> String {
    ["at_least: ", "buffered: "]
        .iter()
        .fold(line, |line, name| match line.split_once(name) {
            Some((head, tail)) => {
                let rest = tail.trim_start_matches(|c: char| c.is_ascii_digit());
                format!("{head}{name}N{rest}")
            }
            None => line,
        })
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
        if label == "client" {
            cases.extend(client_only());
        }
        for case in &cases {
            let outcome = replay(label, case, run);
            record.push_str(&outcome.record);
            if !outcome.split_mismatch.is_empty() {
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

/// A start line over the head cap whose junk holds a `$`, with what looks like the length of a frame,
/// and an answer behind the frame. Read whole, the frame was once found; in pieces the line was
/// already too long.
fn over_long_line(kind: Kind) -> Vec<u8> {
    const PRINTABLE_LEN: &[u8; 2] = b"!!";
    let payload = vec![b'b'; usize::from(u16::from_be_bytes(*PRINTABLE_LEN))];
    cat(&[
        b"A ",
        &[b'a'; SMALL_HEAD - 20],
        b"$a",
        PRINTABLE_LEN,
        &payload,
        &message(kind, 0, b"", Term::Crlf),
    ])
}

#[test]
fn a_start_line_over_the_head_cap_ends_the_stream_however_it_is_cut() {
    let wire = over_long_line(Kind::Response);
    let whole = coalesce(client_run(&wire, &[], true));
    assert!(
        matches!(&whole[..], [only] if only.contains("HeaderUnterminated")),
        "{whole:?}"
    );
    for piece in [1, 7, SMALL_HEAD, SMALL_HEAD + 1, 4096] {
        let cuts: Vec<usize> = (piece..wire.len()).step_by(piece).collect();
        assert_eq!(coalesce(client_run(&wire, &cuts, true)), whole, "{piece}");
    }
}

#[test]
fn a_message_or_a_frame_over_the_cap_is_refused_whole_as_in_pieces() {
    let body = |len| message(Kind::Response, 0, &vec![b'x'; len], Term::Crlf);
    let head = body(1000).len() - 1000;
    for (wire, is_refused) in [
        (body(SMALL_INBOUND - head), false),
        (body(SMALL_INBOUND - head + 1), true),
        (frame(0, &vec![b'x'; SMALL_INBOUND - 4]), false),
        (frame(0, &vec![b'x'; SMALL_INBOUND - 3]), true),
    ] {
        let whole = coalesce(client_run(&wire, &[], true));
        assert_eq!(whole[0].starts_with("error"), is_refused, "{}", wire.len());
        for cut in [1, 5, 100, wire.len() - 1] {
            assert_eq!(coalesce(client_run(&wire, &[cut], true)), whole);
        }
    }
    let body = |len| message(Kind::Request, 0, &vec![b'x'; len], Term::Crlf);
    let head = body(900).len() - 900;
    for (wire, is_refused) in [
        (body(SMALL_MESSAGE - head), false),
        (body(SMALL_MESSAGE - head + 1), true),
    ] {
        let whole = coalesce(server_run(&wire, &[], true));
        assert_eq!(whole[0].starts_with("error"), is_refused, "{}", wire.len());
        for cut in [1, 100, wire.len() - 1] {
            assert_eq!(coalesce(server_run(&wire, &[cut], true)), whole);
        }
    }
}

struct Random(u64);

impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % limit as u64).expect("fits")
    }

    fn pick<'a>(&mut self, atoms: &[&'a [u8]]) -> &'a [u8] {
        atoms[self.below(atoms.len())]
    }
}

/// Streams of parts of messages, frames and junk, with lines and bodies about as long as the caps.
fn random_stream(random: &mut Random) -> Vec<u8> {
    const ATOMS: &[&[u8]] = &[
        b"RTSP/1.0 200 OK\r\nCSeq: 0\r\n\r\n",
        b"RTSP/1.0 200 OK\nCSeq: 1\nContent-Length: 3\n\nabc",
        b"OPTIONS * RTSP/1.0\r\nCSeq: 1\r\n\r\n",
        b"RTSP/1.0 200 OK\r\n",
        b"OPTIONS * RTSP/1.0\r\n",
        b"CSeq: 2\r\n",
        b"Content-Length: 1500\r\n\r\n",
        b"\r\n\r\n",
        b"\r\n",
        b"\r",
        b"\n",
        b" ",
        b"A B ",
        b"a",
        b"RT",
        b"RTSP",
        b"RTSP/",
        b"RTSP/1.0",
        b"/",
        b"1",
        b".",
        b" 200",
        b"\x01",
        b"\x00\xff",
        b"$",
        b"$a!!",
        b"$\x00\x00\x03xyz",
        b"$\x01\x04\x00",
    ];
    let mut wire = Vec::new();
    for _ in 0..=random.below(9) {
        match random.below(12) {
            0 => wire.extend(vec![b'a'; random.below(2 * SMALL_HEAD)]),
            1 => wire.extend(vec![1; random.below(2 * SMALL_HEAD)]),
            2 => wire.extend(vec![b'b'; random.below(9000)]),
            _ => wire.extend_from_slice(random.pick(ATOMS)),
        }
    }
    wire
}

#[test]
fn random_streams_read_the_same_however_they_are_cut() {
    const STREAMS: usize = 6000;
    let mut random = Random(0x9e37_79b9_7f4a_7c15);
    let mut long_lines = 0;
    for _ in 0..STREAMS {
        let wire = random_stream(&mut random);
        let piece = match random.below(3) {
            0 => 1,
            1 => 1 + random.below(SMALL_HEAD),
            _ => 1 + random.below(wire.len().max(1)),
        };
        let cuts: Vec<usize> = (piece..wire.len()).step_by(piece).collect();
        for (name, run) in [("client", client_run as Run), ("server", server_run as Run)] {
            let whole = coalesce(run(&wire, &[], true));
            let error = whole
                .last()
                .filter(|line| line.contains("HeaderUnterminated"));
            long_lines += usize::from(name == "client" && error.is_some() && wire.contains(&0x24));
            assert_eq!(
                coalesce(run(&wire, &cuts, true)),
                whole,
                "{name} in pieces of {piece}: {}",
                escape(&wire)
            );
        }
    }
    assert!(long_lines > STREAMS / 100, "only {long_lines} over the cap");
}
