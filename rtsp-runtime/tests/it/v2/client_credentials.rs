//! Where credentials go, and where they never do (RFC 7826 §17.4.2, §19.1).

use broadcast_auth::Credentials;
use rtsp_runtime::v2::{
    Client, ClientConfig, ClientError, DescribeRequest, Event, PlayRequest, Rtsp2Timings, Security,
    SessionState, Startup, Withheld,
};

use super::host::{Host, SERVER, config, limits, setup_headers, uri};

const USER: &str = "alice";
const PASSWORD: &str = "hunter2-secret";
const TOKEN: &str = "bearer-token-secret";
/// `alice:hunter2-secret` in base64.
const BASIC_VALUE: &str = "YWxpY2U6aHVudGVyMi1zZWNyZXQ=";

const BASIC: &str = "WWW-Authenticate: Basic realm=\"r\"";
const DIGEST: &str = "WWW-Authenticate: Digest realm=\"r\", nonce=\"n1\", qop=\"auth\"";
const EITHER: &str = "WWW-Authenticate: Basic realm=\"r\"\nWWW-Authenticate: Digest realm=\"r\", nonce=\"n1\", qop=\"auth\"";
const STALE: &str = "WWW-Authenticate: Digest realm=\"r\", nonce=\"n2\", qop=\"auth\", stale=true";

fn host(security: Security) -> Host {
    let mut host = Host::new(config(SERVER));
    host.client
        .set_credentials(Credentials::new(USER, PASSWORD));
    host.connect(security);
    host
}

fn assert_no_secret(rendered: &str) {
    for secret in [PASSWORD, BASIC_VALUE, TOKEN, "Authorization", "response="] {
        assert!(!rendered.contains(secret), "{secret} in {rendered}");
    }
}

fn describe(host: &mut Host) {
    host.client
        .describe(&uri(SERVER), DescribeRequest::new(), host.now)
        .unwrap();
}

#[test]
fn a_401_is_answered_with_digest_under_the_same_request() {
    for challenge in [DIGEST, EITHER] {
        let mut host = host(Security::Plain);
        let request = host
            .client
            .describe(&uri(SERVER), DescribeRequest::new(), host.now)
            .unwrap();
        let first = host.sent_one();
        assert_eq!(first.header("Authorization"), None);
        host.answer(first.cseq(), 401, challenge);
        let again = host.sent_one();
        assert_eq!(again.cseq(), first.cseq() + 1);
        assert_eq!((&again.method, &again.uri), (&first.method, &first.uri));
        let value = again.header("Authorization").unwrap();
        assert!(value.starts_with("Digest "), "{value}");
        assert!(value.contains("nc=00000001"), "{value}");
        assert!(value.contains(&format!("uri=\"{SERVER}\"")), "{value}");
        assert!(host.events().is_empty(), "the caller has nothing to do");
        host.answer(again.cseq(), 200, "");
        assert!(
            matches!(&host.events()[..], [Event::Response { request: told, .. }]
            if *told == request)
        );

        // The next request has it from the start.
        describe(&mut host);
        let next = host.sent_one();
        assert!(
            next.header("Authorization")
                .unwrap()
                .contains("nc=00000002")
        );
    }
}

#[test]
fn basic_is_refused_without_tls() {
    let mut host = host(Security::Plain);
    describe(&mut host);
    let cseq = host.sent_one().cseq();
    host.answer(cseq, 401, BASIC);
    assert_eq!(host.sent(), []);
    let events = host.events();
    assert!(
        matches!(&events[..], [
            Event::CredentialsWithheld { reason: Withheld::InsecureConnection, .. },
            Event::Response { answer, .. },
        ] if answer.status().code() == 401),
        "{events:?}"
    );
    // Nor later, although the client knows now what the server wants.
    describe(&mut host);
    assert_eq!(host.sent_one().header("Authorization"), None);
}

#[test]
fn basic_goes_over_tls() {
    let mut host = host(Security::Tls);
    describe(&mut host);
    let cseq = host.sent_one().cseq();
    host.answer(cseq, 401, BASIC);
    let again = host.sent_one();
    let value = again.header("Authorization").unwrap();
    assert_eq!(value, format!("Basic {BASIC_VALUE}"));
}

/// The challenge of a TLS connection is not answered on a plain one that comes after it.
#[test]
fn basic_learnt_over_tls_stays_there() {
    let mut host = host(Security::Tls);
    describe(&mut host);
    let cseq = host.sent_one().cseq();
    host.answer(cseq, 401, BASIC);
    assert!(host.sent_one().header("Authorization").is_some());
    host.client.on_closed(host.now);
    host.connect(Security::Plain);
    describe(&mut host);
    assert_eq!(host.sent_one().header("Authorization"), None);
}

/// RFC 6750 §5.3: a bearer token needs TLS as much as a password does.
#[test]
fn a_bearer_token_needs_tls_too() {
    for (security, goes) in [(Security::Plain, false), (Security::Tls, true)] {
        let mut host = Host::new(config(SERVER));
        host.client.set_credentials(Credentials::bearer(TOKEN));
        host.connect(security);
        describe(&mut host);
        let cseq = host.sent_one().cseq();
        host.answer(cseq, 401, "WWW-Authenticate: Bearer realm=\"r\"");
        assert_eq!(host.sent().len(), usize::from(goes));
    }
}

#[test]
fn wrong_credentials_are_tried_once_and_a_stale_nonce_again() {
    let mut host = host(Security::Plain);
    describe(&mut host);
    let first = host.sent_one().cseq();
    host.answer(first, 401, DIGEST);
    let second = host.sent_one().cseq();
    host.answer(second, 401, STALE);
    let third = host.sent_one();
    assert!(third.header("Authorization").unwrap().contains("n2"));
    host.answer(third.cseq(), 401, DIGEST);
    assert_eq!(host.sent(), []);
    let events = host.events();
    assert!(
        matches!(&events[..], [Event::Response { answer, .. }] if answer.status().code() == 401),
        "{events:?}"
    );
}

#[test]
fn a_server_that_always_says_stale_is_not_followed_for_ever() {
    let mut host = host(Security::Plain);
    let retries = usize::from(limits().transport.max_auth_retries);
    describe(&mut host);
    let mut sent = 0;
    while let [request] = &host.sent()[..] {
        sent += 1;
        assert!(sent <= retries + 1);
        let cseq = request.cseq();
        host.answer(cseq, 401, STALE);
    }
    assert_eq!(sent, retries + 1);
    assert_eq!(host.news().len(), 1);
}

#[test]
fn a_401_that_cannot_be_answered() {
    for challenge in ["", "WWW-Authenticate: Negotiate", "WWW-Authenticate: \""] {
        let mut host = host(Security::Tls);
        describe(&mut host);
        let cseq = host.sent_one().cseq();
        host.answer(cseq, 401, challenge);
        let events = host.news();
        assert!(
            matches!(
                &events[..],
                [
                    Event::CredentialsWithheld {
                        reason: Withheld::UnusableChallenge,
                        ..
                    },
                    Event::Response { .. },
                ]
            ),
            "{challenge}: {events:?}"
        );
    }
    let mut host = Host::connected();
    describe(&mut host);
    let cseq = host.sent_one().cseq();
    host.answer(cseq, 401, DIGEST);
    assert_eq!(
        host.events().len(),
        1,
        "without credentials there is nothing to withhold"
    );
}

/// Every request of a pipeline is challenged, and each is sent again in its place.
#[test]
fn a_pipeline_behind_a_401() {
    let mut host = host(Security::Plain);
    let session = host.client.open(Startup::Pipelined).unwrap();
    host.setup(session, 0);
    host.setup(session, 1);
    host.client
        .play(session, &uri(SERVER), PlayRequest::new(), host.now)
        .unwrap();
    let first = host.sent();
    for request in &first {
        host.answer(request.cseq(), 401, DIGEST);
    }
    let again = host.sent();
    let methods: Vec<_> = again.iter().map(|r| r.method.as_str()).collect();
    assert_eq!(methods, ["SETUP", "SETUP", "PLAY"]);
    for (request, before) in again.iter().zip(&first) {
        assert_eq!(request.header("Transport"), before.header("Transport"));
        assert_eq!(
            request.header("Pipelined-Requests"),
            first[0].header("Pipelined-Requests")
        );
    }
    host.answer(again[0].cseq(), 200, &setup_headers("abcdefgh", 0));
    host.answer(again[1].cseq(), 200, &setup_headers("abcdefgh", 2));
    host.answer(
        again[2].cseq(),
        200,
        "Session: abcdefgh\nRange: npt=0-\nSeek-Style: RAP",
    );
    assert_eq!(host.events().len(), 3);
    assert_eq!(host.client.state(session), Some(SessionState::Play));
}

/// Only the PAUSE is challenged and sent again, so the server gets to it after the PLAY behind it.
#[test]
fn a_request_sent_again_counts_from_its_new_place() {
    let mut host = host(Security::Plain);
    let session = host.ready("abcdefgh", 1);
    host.client.pause(session, &uri(SERVER), host.now).unwrap();
    host.client
        .play(session, &uri(SERVER), PlayRequest::new(), host.now)
        .unwrap();
    let sent = host.sent();
    host.answer(sent[0].cseq(), 401, DIGEST);
    host.answer(
        sent[1].cseq(),
        200,
        "Session: abcdefgh\nRange: npt=0-\nSeek-Style: RAP",
    );
    let pause = host.sent_one();
    assert_eq!(host.client.state(session), Some(SessionState::Play));
    host.answer(pause.cseq(), 200, "Session: abcdefgh\nRange: npt=0-");
    assert_eq!(host.client.state(session), Some(SessionState::Ready));
}

#[test]
fn no_debug_output_event_or_error_holds_a_secret() {
    for (security, challenge) in [
        (Security::Plain, DIGEST),
        (Security::Plain, BASIC),
        (Security::Tls, BASIC),
    ] {
        let with_password = format!("rtsp://{USER}:{PASSWORD}@example.com/movie/");
        let config =
            ClientConfig::new(&uri(&with_password), limits(), Rtsp2Timings::rfc7826()).unwrap();
        assert_no_secret(&format!("{config:?}"));
        let mut host = Host::new(config);
        host.client
            .set_credentials(Credentials::new(USER, PASSWORD));
        host.connect(security);
        // The user information of a URI does not reach the request line.
        host.client
            .describe(&uri(&with_password), DescribeRequest::new(), host.now)
            .unwrap();
        let sent = host.sent_one();
        assert_eq!(sent.uri, SERVER);
        host.answer(sent.cseq(), 401, challenge);
        assert_no_secret(&format!("{:?}", host.client));
        for action in host.actions() {
            assert_no_secret(&format!("{action:?}"));
        }
        assert_no_secret(&format!("{:?}", host.events()));
        let elsewhere = uri(&format!("rtsp://{USER}:{PASSWORD}@other.example/"));
        let error = host
            .client
            .describe(&elsewhere, DescribeRequest::new(), host.now)
            .unwrap_err();
        assert_no_secret(&format!("{error} {error:?}"));
    }
}

/// The client has one server for life: after a redirection to another one, nothing of it goes there.
#[test]
fn credentials_stay_with_their_server_after_a_redirection() {
    const OTHER: &str = "rtsp://other.example/movie/";
    let mut host = host(Security::Plain);
    describe(&mut host);
    let cseq = host.sent_one().cseq();
    host.answer(cseq, 401, DIGEST);
    let cseq = host.sent_one().cseq();
    host.answer(cseq, 302, &format!("Location: {OTHER}"));
    let [Event::Response { answer, .. }] = &host.events()[..] else {
        panic!("one answer");
    };
    let location = answer.location().unwrap().clone();
    assert_eq!(location.as_str(), OTHER);
    assert_eq!(host.sent(), [], "it is not followed");
    for elsewhere in [
        OTHER,
        "rtsps://example.com/movie/",
        "rtsp://example.com:8554/movie/",
    ] {
        let made = host
            .client
            .describe(&uri(elsewhere), DescribeRequest::new(), host.now);
        assert!(
            matches!(made, Err(ClientError::AnotherServer)),
            "{elsewhere}"
        );
    }
    assert_eq!(host.sent(), []);

    // The client for the other server knows nothing of them, even when it is asked.
    let mut other = Host {
        client: Client::new(config(location.as_str())),
        now: host.now,
    };
    other.connect(Security::Plain);
    other
        .client
        .describe(&location, DescribeRequest::new(), other.now)
        .unwrap();
    let cseq = other.sent_one().cseq();
    other.answer(cseq, 401, DIGEST);
    assert_eq!(other.sent(), []);
}

#[test]
fn an_rtsps_server_needs_tls() {
    let mut host = Host::new(config("rtsps://example.com/"));
    let refused = host.client.on_connected(Security::Plain, host.now);
    assert!(matches!(refused, Err(ClientError::TlsRequired)));
    assert!(!host.client.is_connected());
    host.connect(Security::Tls);
    for not_rtsp in ["http://example.com/", "rtsp:opaque"] {
        let config = ClientConfig::new(&uri(not_rtsp), limits(), Rtsp2Timings::rfc7826());
        assert!(
            matches!(config, Err(ClientError::NotAnRtspUri)),
            "{not_rtsp}"
        );
    }
}

#[test]
fn a_challenge_of_an_earlier_connection_is_answered_from_the_first_request() {
    let digest = DIGEST.split_once(": ").unwrap().1;
    let basic = BASIC.split_once(": ").unwrap().1;
    for (challenge, security, is_sent) in [
        (digest, Security::Plain, true),
        (basic, Security::Tls, true),
        (basic, Security::Plain, false),
    ] {
        let mut host = Host::new(config(SERVER));
        host.client
            .set_credentials_for(Credentials::new(USER, PASSWORD), challenge)
            .unwrap();
        host.connect(security);
        describe(&mut host);
        let first = host.sent_one();
        let has = first.header("Authorization").is_some();
        assert_eq!(has, is_sent, "{challenge} over {security}");
    }
}

#[test]
fn credentials_that_cannot_answer_the_earlier_challenge_are_set_all_the_same() {
    let mut host = Host::new(config(SERVER));
    let refused = host
        .client
        .set_credentials_for(Credentials::new(USER, PASSWORD), "Negotiate");
    assert!(
        matches!(refused, Err(ClientError::Engine(_))),
        "{refused:?}"
    );
    host.connect(Security::Plain);
    describe(&mut host);
    let first = host.sent_one();
    assert_eq!(first.header("Authorization"), None);
    host.answer(first.cseq(), 401, DIGEST);
    assert!(host.sent_one().header("Authorization").is_some());
}

// --- `qop=auth-int` (RFC 7616 §3.4.3, §3.4.4) ---------------------------------

const ORACLE_AUTH: &str = "7001798096d6db7e64c2bfb07d2fe2e3913edecb9be534ec08965c57e4574c81";
const ORACLE_AUTH_INT: &str = "02a50727473a8f4a62c83a9810259939e1ded53c032339421345443ea46e5cc2";

fn sha256(data: &[u8]) -> String {
    use sha2::Digest;
    let digest = sha2::Sha256::digest(data);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The `response` of RFC 7616 §3.4.1 for SHA-256, written from its text and not with the crate that the
/// client uses.
fn expected_response(sent: &super::host::Sent, qop: &str, nc: &str, cnonce: &str) -> String {
    let secret = sha256(format!("{USER}:r:{PASSWORD}").as_bytes());
    let mut request = format!("{}:{}", sent.method, sent.uri);
    if qop == "auth-int" {
        request.push_str(&format!(":{}", sha256(&sent.body)));
    }
    let request = sha256(request.as_bytes());
    sha256(format!("{secret}:n1:{nc}:{cnonce}:{qop}:{request}").as_bytes())
}

fn field<'a>(value: &'a str, name: &str) -> &'a str {
    let fields = value.trim_start_matches("Digest ").split(',');
    let mut pairs = fields.filter_map(|field| field.trim().split_once('='));
    let (_, value) = pairs.find(|(found, _)| *found == name).expect(name);
    value.trim_matches('"')
}

/// The oracle against values made with python's `hashlib`.
#[test]
fn the_oracle_of_the_digest_is_right() {
    let sent = super::host::Sent {
        method: "SET_PARAMETER".to_owned(),
        uri: SERVER.to_owned(),
        headers: Vec::new(),
        body: b"volume: 3\r\n".to_vec(),
    };
    let response = |qop| expected_response(&sent, qop, "00000001", "c1");
    assert_eq!(response("auth"), ORACLE_AUTH);
    assert_eq!(response("auth-int"), ORACLE_AUTH_INT);
}

/// The body of a request goes into the digest when the server offers nothing but `auth-int`.
#[test]
fn auth_int_covers_the_body() {
    use rtsp_runtime::v2::{ParameterRequest, TextParameter, TextParameters};
    let volume = TextParameter::new("volume".try_into().unwrap(), "3").unwrap();
    let bodies = [TextParameters::new([volume]), TextParameters::default()];
    for (offer, qop) in [("auth-int", "auth-int"), ("auth,auth-int", "auth")] {
        for body in &bodies {
            let mut host = host(Security::Plain);
            let request = ParameterRequest::new().with_parameters(body);
            host.client
                .set_parameter(None, &uri(SERVER), request, host.now)
                .unwrap();
            let cseq = host.sent_one().cseq();
            let challenge = format!(
                "WWW-Authenticate: Digest realm=\"r\", nonce=\"n1\", algorithm=SHA-256, qop=\"{offer}\""
            );
            host.answer(cseq, 401, &challenge);
            let again = host.sent_one();
            assert_eq!(again.body, body.to_string().into_bytes());
            let value = again.header("Authorization").unwrap();
            assert_eq!(field(value, "qop"), qop);
            let wanted = expected_response(&again, qop, field(value, "nc"), field(value, "cnonce"));
            assert_eq!(field(value, "response"), wanted, "{offer} {body}");
        }
    }
}
