//! `text/parameters` (RFC 7826 App. F) as a codec, and the client's use of it (§13.8, §13.9).

use broadcast_core::Profile;
use broadcast_core::damage::{Damage, Severity};
use rtsp_runtime::Method;
use rtsp_runtime::v2::{
    Event, HeaderName, ParameterError, ParameterFault, ParameterLimits, ParameterName,
    ParameterRequest, ParsedParameters, Reading, TextParameter, TextParameters,
};

use super::host::{Host, SERVER, uri};

fn small() -> ParameterLimits {
    ParameterLimits::for_profile(Profile::Embedded)
}

fn name(text: &str) -> ParameterName {
    text.try_into().unwrap()
}

fn set(text: &str, value: &str) -> TextParameter {
    TextParameter::new(name(text), value).unwrap()
}

fn strict(body: impl AsRef<[u8]>) -> Result<TextParameters, ParameterError> {
    let parsed = TextParameters::parse(body.as_ref(), &small(), Reading::Strict)?;
    assert_eq!(parsed.reports(), [], "strict reading reports nothing");
    Ok(parsed.into_parts().0)
}

fn best_effort(body: impl AsRef<[u8]>) -> ParsedParameters {
    TextParameters::parse(body.as_ref(), &small(), Reading::BestEffort).unwrap()
}

/// The bodies of §13.8 and §13.9, whose `Content-Length` counts them with a CRLF on each line.
#[test]
fn the_examples_of_the_rfc() {
    let asked = "packets_received\r\njitter\r\n";
    assert_eq!(asked.len(), 26);
    let queries = TextParameters::queries([name("packets_received"), name("jitter")]);
    assert_eq!(strict(asked).unwrap(), queries);
    assert_eq!(queries.to_string(), asked);

    let told = "packets_received: 10\r\njitter: 0.3838\r\n";
    assert_eq!(told.len(), 38);
    let values = TextParameters::new([set("packets_received", "10"), set("jitter", "0.3838")]);
    assert_eq!(strict(told).unwrap(), values);
    assert_eq!(values.to_string(), told);
    assert_eq!(values.get("jitter"), Some("0.3838"));
    assert_eq!(values.get("Jitter"), None, "names compare as written");
    assert_eq!(queries.get("jitter"), None);
}

#[test]
fn what_the_grammar_allows() {
    let read = |body: &str| strict(body).unwrap().entries().to_vec();
    assert_eq!(strict("").unwrap(), TextParameters::default());
    assert!(strict("").unwrap().is_empty());
    assert_eq!(read("a:\r\n"), [set("a", "")]);
    assert_eq!(read("a: \t \r\n"), [set("a", "")]);
    assert_eq!(read("a \t:b\r\n"), [set("a", "b")]);
    assert_eq!(read("a:b:c\r\n"), [set("a", "b:c")]);
    assert_eq!(read("a:  b \t c  \r\n"), [set("a", "b \t c")]);
    assert_eq!(read("!~/9\r\n"), [TextParameter::query(name("!~/9"))]);
    assert_eq!(read("name: Zoë ✓\r\n"), [set("name", "Zoë ✓")]);
    let twice = strict("a\r\na: 1\r\na: 2\r\n").unwrap();
    assert_eq!(twice.entries().len(), 3);
    assert_eq!(twice.get("a"), Some("1"), "the first that has a value");
}

#[test]
fn what_it_does_not() {
    use ParameterFault::{ControlCharacter, LineEnd, Name, NotUtf8};
    let cases: [(&[u8], usize, ParameterFault, usize); 12] = [
        (b"a: 1\r\nb", 2, LineEnd, 2),
        (b"a: 1\nb\r\n", 1, LineEnd, 2),
        (b"a\r", 1, Name, 0),
        (b"\r\n", 1, Name, 0),
        (b"a\r\n\r\nb\r\n", 2, Name, 2),
        (b": 1\r\n", 1, Name, 0),
        (b" a: 1\r\n", 1, Name, 0),
        (b"a b\r\n", 1, Name, 0),
        ("é: 1\r\na\r\n".as_bytes(), 1, Name, 1),
        (b"a: \x7f\r\n", 1, ControlCharacter, 0),
        (b"a: 1\r2\r\n", 1, ControlCharacter, 0),
        (b"a: \xff\r\nb\r\n", 1, NotUtf8, 1),
    ];
    for (body, at, wanted, kept) in cases {
        let error = strict(body).unwrap_err();
        let ParameterError::Line { line, fault, .. } = error else {
            panic!("{error:?}")
        };
        assert_eq!((line, fault), (at, wanted), "{body:?}");
        let parsed = best_effort(body);
        let reports: Vec<_> = parsed
            .reports()
            .iter()
            .map(|report| (report.line(), report.fault()))
            .collect();
        assert_eq!(reports, [(at, wanted)], "{body:?}");
        assert_eq!(parsed.value().entries().len(), kept, "{body:?}");
    }
}

#[test]
fn a_report_is_damage() {
    let severity = |body: &[u8]| Damage::from(best_effort(body).reports()[0]).severity();
    assert_eq!(severity(b"a"), Severity::Informational, "nothing is lost");
    assert_eq!(severity(b"a b\r\n"), Severity::Degraded);
}

#[test]
fn the_limits_are_the_callers() {
    let limits = small().with_max_bytes(6).with_max_parameters(2);
    for reading in [Reading::Strict, Reading::BestEffort] {
        let parse = |body: &str| TextParameters::parse(body.as_bytes(), &limits, reading);
        assert_eq!(parse("a\r\nb\r\n").unwrap().value().entries().len(), 2);
        let over = |body| match parse(body) {
            Err(ParameterError::Limit(limit)) => (limit.what, limit.limit, limit.value),
            other => panic!("{other:?}"),
        };
        assert_eq!(over("ab\r\nb\r\n"), ("bytes of parameters", 6, 7));
        let limits = limits.with_max_bytes(9);
        let third = TextParameters::parse(b"a\r\nb\r\nc\r\n", &limits, reading);
        let Err(ParameterError::Limit(limit)) = third else {
            panic!("{third:?}")
        };
        assert_eq!((limit.what, limit.limit, limit.value), ("parameters", 2, 3));
    }
}

/// Nothing that can be built can start another line, and what is written is read back.
#[test]
fn what_is_written_is_read_back() {
    for bad in ["", "a:", "a b", "a\r\nb", "\u{7f}", "é"] {
        assert_eq!(ParameterName::try_from(bad), Err(ParameterFault::Name));
    }
    let value = |value: &str| TextParameter::new(name("a"), value);
    assert_eq!(value("1\r\nb: 2"), Err(ParameterFault::ControlCharacter));
    assert_eq!(value(" 1"), Err(ParameterFault::WhiteSpace));
    assert_eq!(value("1\t"), Err(ParameterFault::WhiteSpace));
    let all = TextParameters::new([
        TextParameter::query(name("a")),
        set("b", ""),
        set("c", ": \t:"),
        set("d", "ü"),
    ]);
    assert_eq!(strict(all.to_string()).unwrap(), all);
    assert_eq!(all.to_string(), "a\r\nb:\r\nc: : \t:\r\nd: ü\r\n");
}

// --- The client -------------------------------------------------------------

#[test]
fn the_client_asks_by_name_and_reads_the_values() {
    let mut host = Host::connected();
    let request = ParameterRequest::new()
        .with_names([name("packets_received"), name("jitter")])
        .with_query(HeaderName::Range)
        .unwrap();
    host.client
        .get_parameter(None, &uri(SERVER), request, host.now)
        .unwrap();
    let sent = host.sent_one();
    assert_eq!(sent.method, "GET_PARAMETER");
    assert_eq!(sent.header("Content-Type"), Some("text/parameters"));
    assert_eq!(sent.header("Content-Length"), Some("26"));
    assert_eq!(sent.body, b"packets_received\r\njitter\r\n");

    let body = "packets_received: 10\r\njitter: 0.3838\r\n";
    host.receive(format!(
        "RTSP/2.0 200 OK\r\nCSeq: {}\r\nContent-Type: Text/Parameters; charset=UTF-8\r\n\
         Content-Length: {}\r\n\r\n{body}",
        sent.cseq(),
        body.len()
    ));
    let events = host.events();
    let [Event::Response { answer, method, .. }] = &events[..] else {
        panic!("{events:?}")
    };
    assert_eq!(*method, Method::GetParameter);
    let parameters = answer.parameters(&small()).unwrap().unwrap();
    assert_eq!(parameters.value().get("packets_received"), Some("10"));
    let error = answer.parameters(&small().with_max_parameters(1));
    assert!(matches!(error, Some(Err(ParameterError::Limit(_)))));
}

#[test]
fn the_client_sets_parameters_and_learns_which_are_wrong() {
    let mut host = Host::connected();
    let wanted = TextParameters::new([set("barparam", "barstuff")]);
    let request = ParameterRequest::new().with_parameters(&wanted);
    host.client
        .set_parameter(None, &uri(SERVER), request, host.now)
        .unwrap();
    let sent = host.sent_one();
    assert_eq!(sent.body, b"barparam: barstuff\r\n");
    // §13.9 has this example; the line end is wrong here, which is told and costs nothing.
    host.receive(format!(
        "RTSP/2.0 451 Parameter Not Understood\r\nCSeq: {}\r\nContent-Type: text/parameters\r\n\
         Content-Length: 9\r\n\r\nbarparam\n",
        sent.cseq()
    ));
    let events = host.events();
    let [Event::Response { answer, .. }] = &events[..] else {
        panic!("{events:?}")
    };
    let (wrong, reports) = answer.parameters(&small()).unwrap().unwrap().into_parts();
    assert_eq!(wrong, TextParameters::queries([name("barparam")]));
    assert_eq!(reports.len(), 1);
}

#[test]
fn a_body_of_another_kind_holds_no_parameters() {
    for (content_type, body) in [
        ("Content-Type: text/plain\r\n", "a\r\n"),
        ("Content-Type: text/parameters2\r\n", "a\r\n"),
        ("", "a\r\n"),
        ("Content-Type: text/parameters\r\n", ""),
    ] {
        let mut host = Host::connected();
        host.client
            .get_parameter(None, &uri(SERVER), ParameterRequest::new(), host.now)
            .unwrap();
        let cseq = host.sent_one().cseq();
        host.receive(format!(
            "RTSP/2.0 200 OK\r\nCSeq: {cseq}\r\n{content_type}Content-Length: {}\r\n\r\n{body}",
            body.len()
        ));
        let events = host.events();
        let [Event::Response { answer, .. }] = &events[..] else {
            panic!("{events:?}")
        };
        assert_eq!(answer.parameters(&small()), None, "{content_type}{body}");
    }
}
