//! No `Debug` output of `v2` has a message body, a media payload, the value of a parameter, the user
//! information or the query of a URL, or a session identifier: a `{:?}` ends up in logs.

use core::fmt::Debug;
use std::collections::BTreeMap;

use broadcast_auth::Credentials;
use broadcast_core::Profile;
use broadcast_core::stage::Instant;
use rtsp_runtime::v2::*;
use rtsp_runtime::{InterleavedFrame, StatusCode};
use workspace_guards::scan::non_test_source;

use super::bench::{Bench, npt, stored, ticket, uri};
use super::host::{self, Host, answer, request};
use super::server_asks::at_once;

/// In every place of an example where a secret can be. It is a session identifier too.
const SECRET: &str = "hunter2";
const URL: &str = "rtsp://alice:hunter2@example.com/movie/?sig=hunter2";

/// Types with text in them that is no secret.
const HARMLESS: [(&str, &str); 14] = [
    ("DescribeRequest", "media types"),
    ("ExtensionRange", "a time"),
    ("ExtensionToken", "a token that RFC 7826 leaves open"),
    ("HostName", "a host"),
    ("MessageTag", "a version"),
    ("OptionsAnswer", "methods"),
    ("ParameterName", "a name; the value is in TextParameter"),
    ("PropertyExtension", "a property of the media"),
    ("RequestStatus", "a reason phrase"),
    (
        "Requester",
        "who asks, by address and name, which logs are for",
    ),
    (
        "ServerConfig",
        "the Server header; the rest is said to be there",
    ),
    ("TerminateReason", "a message for the user"),
    ("Timestamp", "a number"),
    (
        "ErrorAnswer",
        "headers of the engine's own; its body is here too",
    ),
];

/// Field types that can hold a secret.
const CARRIERS: [&str; 13] = [
    "String",
    "Url",
    "Vec<u8>",
    "Bytes",
    "RequestBytes",
    "Unprinted",
    "Veiled",
    "Body",
    "Headers",
    "Backlog",
    "Inlet",
    "InterleavedFrame",
    "SessionToken",
];

#[derive(Default)]
struct Printed(BTreeMap<&'static str, String>);

impl Printed {
    fn add(&mut self, name: &'static str, example: &impl Debug) {
        let printed = self.0.entry(name).or_default();
        printed.push_str(&format!("{example:?} {example:#?}\n"));
    }
}

fn channels() -> TransportSpec {
    let channels = InterleavedChannels::new(0, 1).unwrap();
    TransportSpec::interleaved(RtpProfile::Avp, channels)
}

fn values(printed: &mut Printed) {
    let limits = HeaderLimits::for_profile(Profile::Device);
    let token = SessionToken::try_from(SECRET).unwrap();
    printed.add("SessionToken", &token);
    printed.add("Session", &Session::new(token));
    printed.add("Parameter", &Parameter::new("key", SECRET).unwrap());
    let srtp = format!(
        "RTP/SAVP;unicast;MIKEY=\"{SECRET}\",RTP/AVP/TCP;unicast;interleaved=0-1;key={SECRET}"
    );
    let offer = TransportOffer::parse(srtp, &limits, Reading::BestEffort).unwrap();
    let ignored = |entry: &&OfferEntry| matches!(entry, OfferEntry::Ignored(_));
    assert!(offer.value().entries().iter().any(|entry| ignored(&entry)));
    printed.add("IgnoredSpec", &offer);
    for reference in [
        URL,
        "track0?sig=hunter2",
        "//alice:hunter2@example.com/track0",
    ] {
        let stream = StreamInfo::from_reference(reference, SsrcInfo::new(1, 2, 3)).unwrap();
        printed.add("StreamInfo", &RtpInfo::new([stream]));
    }
    printed.add(
        "InterleavedFrame",
        &InterleavedFrame::new(0, SECRET.as_bytes().to_vec()),
    );
    printed.add("TextParameter", &parameters());
}

fn parameters() -> TextParameters {
    let name = ParameterName::try_from("password").unwrap();
    TextParameters::new([TextParameter::new(name, SECRET).unwrap()])
}

fn answers(printed: &mut Printed) {
    let describe = DescribeAnswer::new("text/plain", SECRET).unwrap();
    let describe = describe.with_content_base(uri(URL));
    printed.add("DescribeAnswer", &describe);
    printed.add("ServerAnswer", &ServerAnswer::from(describe));
    let setup = SetupAnswer::new(channels(), npt(), stored(), MediaExtent::Unchanged);
    printed.add("SetupAnswer", &setup.unwrap().with_aggregate(uri(URL)));
    printed.add(
        "ParameterAnswer",
        &ParameterAnswer::new().with_parameters(parameters()),
    );
    let refused = ErrorAnswer::new(StatusCode::Forbidden).unwrap();
    printed.add(
        "ErrorAnswer",
        &refused.with_body("text/plain", SECRET).unwrap(),
    );
    printed.add(
        "RedirectAnswer",
        &RedirectAnswer::new(Redirection::Found, uri(URL)).unwrap(),
    );
    printed.add(
        "SessionRedirect",
        &SessionRedirect::new(uri(URL), at_once()).unwrap(),
    );
    let everybody = ConnectionRedirect::new(at_once());
    printed.add(
        "ConnectionRedirect",
        &everybody.with_location(&uri(URL)).unwrap(),
    );
}

/// The server, with a session whose identifier is the secret, asked in every way that holds one.
fn server(printed: &mut Printed) {
    let bytes = |text: &str| -> Vec<u8> { text.bytes().cycle().take(16).collect() };
    let limits = Rtsp2ServerLimits::for_profile(Profile::Device);
    let config = ServerConfig::new(limits, Rtsp2ServerTimings::rfc7826()).unwrap();
    let mut bench = Bench::new(config.with_entropy(move |fill| {
        fill.copy_from_slice(&bytes(SECRET));
        Ok(())
    }));
    bench.accept(1);
    let id = bench.ready(1, 1).1;
    let asked = [
        format!("DESCRIBE {URL} RTSP/2.0\r\nCSeq: 1\r\nSession: {id}\r\n\r\n"),
        format!("$\u{1}\0\u{7}{SECRET}"),
        format!(
            "SET_PARAMETER {URL} RTSP/2.0\r\nCSeq: 2\r\nSession: {id}\r\n\
             Content-Type: text/parameters\r\nContent-Length: 12\r\n\r\nkey: hunter2"
        ),
        format!("PLAY {URL} RTSP/2.0\r\nCSeq: 3\r\nSession: {id}\r\n\r\n"),
    ];
    for asked in asked {
        bench.feed(1, asked.as_bytes());
        for event in bench.events() {
            if let ServerEvent::Describe { uri, .. } = &event {
                printed.add("RequestUri", uri);
            }
            printed.add("ServerEvent", &event);
            if let Some(ticket) = ticket(&event) {
                let answer = ErrorAnswer::new(StatusCode::Forbidden).unwrap();
                let _ = bench.server.respond(ticket, answer, bench.now);
            }
        }
        printed.add("Server", &bench.server);
        while let Some(action) = bench.server.poll(bench.now) {
            printed.add("ServerAction", &action);
        }
    }
    bench.feed(1, format!("OPTIONS {URL} RTSP/2.0\r\nX: {id}").as_bytes());
    printed.add("Server", &bench.server);
    assert!(!format!("{:?}", bench.server).contains(&id));
}

/// The client, with a session of that name, in the middle of everything.
fn client(printed: &mut Printed) {
    let mut host = Host::new(host::config(URL));
    printed.add("ClientConfig", &host::config(URL));
    host.client.set_credentials(Credentials::bearer(SECRET));
    host.connect(Security::Tls);
    let session = host.ready(SECRET, 1);
    let ask = ParameterRequest::new().with_parameters(&parameters());
    printed.add("ParameterRequest", &ask);
    let now = host.now;
    let sent = host.client.set_parameter(None, &uri(URL), ask, now);
    sent.unwrap();
    printed.add("Client", &host.client);
    let now = host.now;
    let bytes = host.client.poll(now).unwrap();
    printed.add("Action", &bytes);
    let cseq = match &bytes {
        Action::Send(bytes) => host::Sent::read(bytes).cseq(),
        other => panic!("{other:?}"),
    };
    let headers = format!("Session: {SECRET}\r\nCSeq: 5\r\nContent-Length: 7");
    let ok = String::from_utf8(answer(cseq, 200, "Content-Type: text/plain")).unwrap();
    let ok = ok.replace("\r\n\r\n", "\r\nContent-Length: 7\r\n\r\nhunter2");
    host.receive(ok);
    host.receive(format!("$\0\0\u{7}{SECRET}"));
    let headers = headers
        .replace("\r\nContent-Length: 7", "")
        .replace('\r', "");
    host.receive(request(
        "PLAY_NOTIFY",
        URL,
        &format!("{headers}\nNotify-Reason: end-of-stream\nRTP-Info: url=\"{URL}\" ssrc=0:seq=1"),
    ));
    host.receive(request(
        "REDIRECT",
        URL,
        &format!("{headers}\nTerminate-Reason: Server-Admin\nLocation: {URL}"),
    ));
    host.receive(b"RTSP/2.0 200 OK\r\nX: hunter2");
    printed.add("Client", &host.client);
    let owner = host.client.channel_owner(0);
    assert_eq!((owner, host.client.state(session)), (None, None));
    for event in host.events() {
        match &event {
            Event::Response { answer, .. } => printed.add("Answer", answer),
            Event::Notified { notification, .. } => printed.add("Notification", notification),
            Event::Media { owner, .. } => printed.add("ChannelOwner", owner.as_ref().unwrap()),
            Event::Redirected { redirect, .. } => {
                printed.add("Redirect", redirect);
                printed.add("Location", redirect.location().unwrap());
            }
            _ => {}
        }
        printed.add("Event", &event);
    }
}

fn probe_and_router(printed: &mut Printed) {
    let now = broadcast_core::stage::Instant::from_millis(1);
    let limits = rtsp_runtime::RtspLimits::for_profile(Profile::Device);
    let config = ProbeConfig::new(host::config(URL), uri(URL), Security::Tls, limits);
    printed.add("ProbeConfig", &config);
    for answer in [
        "RTSP/2.0 200 OK\r\nCSeq: 0\r\nContent-Length: 7\r\n\r\nhunter2",
        "RTSP/1.0 200 OK\r\nCSeq: 0\r\n\r\nhunter2",
    ] {
        let wait = core::time::Duration::from_secs(1);
        let mut probe = Probe::new(config.clone(), wait, now).unwrap();
        printed.add("ProbeAction", &probe.poll(Instant::ZERO));
        let (first, rest) = answer.as_bytes().split_at(20);
        probe.on_data(b"X-hunter2", now).unwrap();
        printed.add("Probe", &probe);
        let mut probe = Probe::new(config.clone(), wait, now).unwrap();
        probe.on_data(first, now).unwrap();
        probe.on_data(rest, now).unwrap();
        printed.add("Probe", &probe);
        printed.add("ProbeOutcome", &probe.next_event().unwrap());
    }
    let versions = AcceptVersions::both();
    let config = RouterConfig::new(versions, limits);
    for first in [
        "OPTIONS * RTSP/1.0",
        "OPTIONS * RTSP/2.0",
        "OPTIONS * RTSP/9.0",
    ] {
        let wait = core::time::Duration::from_secs(1);
        let mut router = Router::new(config.clone(), wait, 3, now);
        let whole = format!("{first}\r\nCSeq: 1\r\nX: {SECRET}\r\n\r\nOPTIONS hunter2");
        router.on_data(whole.as_bytes(), now).unwrap();
        printed.add("Router", &router);
        while let Some(event) = router.next_event() {
            printed.add("RouterEvent", &event);
        }
        while let Some(action) = router.poll(Instant::ZERO) {
            printed.add("RouterAction", &action);
        }
    }
}

/// Every public type of `v2` in whose definition one of the [`CARRIERS`] is named.
fn carriers_in_the_source() -> Vec<String> {
    let mut found = Vec::new();
    for (path, text) in workspace_guards::src_files("rtsp-runtime") {
        if !path.contains("/v2/") {
            continue;
        }
        let source = non_test_source(&text);
        for (at, _) in source.match_indices("\npub ") {
            let item = &source[at + "\npub ".len()..];
            let Some(item) = ["struct ", "enum "]
                .iter()
                .find_map(|k| item.strip_prefix(k))
            else {
                continue;
            };
            let end = item.find("\n}").into_iter().chain(item.find(";\n")).min();
            let is_word = |c: char| c.is_alphanumeric() || c == '_';
            let name: String = item.chars().take_while(|c| is_word(*c)).collect();
            let code = item[..end.unwrap()].lines();
            let body: String = code.filter(|line| !line.trim().starts_with("//")).collect();
            let is_there = |carrier: &&str| {
                let mut places = body[name.len()..].match_indices(*carrier);
                places.any(|(at, _)| {
                    let rest = &body[name.len()..];
                    let before = rest[..at].chars().next_back();
                    let after = rest[at + carrier.len()..].chars().next();
                    !before.is_some_and(is_word) && !after.is_some_and(is_word)
                })
            };
            if !name.is_empty() && CARRIERS.iter().any(is_there) {
                found.push(name);
            }
        }
    }
    found
}

#[test]
fn no_debug_output_has_a_secret_and_no_type_is_left_out() {
    let mut printed = Printed::default();
    values(&mut printed);
    answers(&mut printed);
    server(&mut printed);
    client(&mut printed);
    probe_and_router(&mut printed);

    let as_numbers = format!("{:?}", SECRET.as_bytes());
    let as_numbers = as_numbers.trim_matches(['[', ']']);
    let in_hex: String = SECRET.bytes().map(|byte| format!("{byte:02x}")).collect();
    let mut leaks = Vec::new();
    for (name, text) in &printed.0 {
        let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let has_leaked = |secret: &str| text.contains(secret) || flat.contains(secret);
        if [SECRET, "alice", as_numbers, &in_hex]
            .into_iter()
            .any(has_leaked)
        {
            leaks.push(format!("{name}: {text}"));
        }
    }
    assert!(leaks.is_empty(), "{}", leaks.join("\n"));

    let known = |name: &str| {
        printed.0.contains_key(name) || HARMLESS.iter().any(|(harmless, _)| *harmless == name)
    };
    let found = carriers_in_the_source();
    assert!(found.len() > 30, "{found:?}");
    let new: Vec<_> = found.iter().filter(|name| !known(name)).collect();
    assert!(new.is_empty(), "print them here, or say why not: {new:?}");
    let is_stale = |name: &&str| !found.iter().any(|found| found == name);
    let stale: Vec<_> = HARMLESS
        .iter()
        .map(|(name, _)| *name)
        .filter(is_stale)
        .collect();
    assert!(stale.is_empty(), "{stale:?}");
}
