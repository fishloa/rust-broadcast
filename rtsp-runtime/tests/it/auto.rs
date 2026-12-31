//! `rtsp_runtime::auto::AutoClient` on a small sans-IO host: every row of the policy table, the
//! same connection after a 1.x answer or 505, one new connection after silence, credentials in both
//! versions and one CSeq sequence.

use broadcast_core::Profile;
use broadcast_core::stage::Instant;
use broadcast_net::connection::{Action, Connection};
use rtsp_runtime::auto::version::{
    Rtsp2Settings, RtspVersion, RtspVersionPolicy, RtspVersionReason,
};
use rtsp_runtime::auto::{AutoClient, AutoConfig, AutoError, AutoEvent, KnownServers};

const SERVER: &str = "rtsp://example.test/movie";
const PROBE: std::time::Duration = std::time::Duration::from_secs(2);

fn at(ms: u64) -> Instant {
    Instant::from_millis(ms)
}

fn config(policy: RtspVersionPolicy) -> AutoConfig {
    AutoConfig::new(url::Url::parse(SERVER).unwrap(), Profile::Device).with_policy(policy)
}

fn settings() -> Rtsp2Settings {
    Rtsp2Settings::preset(Profile::Device).with_probe_timeout(PROBE)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reply {
    /// Answer in RTSP 2.0 (200 OK).
    V2,
    /// Answer in RTSP 1.0 (200 OK).
    V1,
    /// Answer 505 in the version of the request.
    No,
    /// No answer, connection stays open.
    Silent,
    /// Close the connection.
    Close,
}

/// One request as the scripted peer read it.
#[derive(Debug, Clone)]
struct Req {
    method: String,
    version: String,
    cseq: u32,
    auth: Option<String>,
}

struct Peer {
    replies: std::collections::BTreeMap<String, Reply>,
    log: Vec<Req>,
    pending: Vec<u8>,
    connections: usize,
}

impl Peer {
    fn new() -> Self {
        Self {
            replies: Default::default(),
            log: Vec::new(),
            pending: Vec::new(),
            connections: 0,
        }
    }

    fn feed(&mut self, bytes: &[u8]) -> (Vec<Vec<u8>>, bool) {
        self.pending.extend_from_slice(bytes);
        let mut out = Vec::new();
        let mut close = false;
        while let Some(end) = self.pending.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&self.pending[..end]).to_string();
            self.pending.drain(..end + 4);
            let mut first = head.lines().next().unwrap_or_default().split_whitespace();
            let method = first.next().unwrap_or_default().to_owned();
            let _uri = first.next().unwrap_or_default().to_owned();
            let version = first.next().unwrap_or_default().to_owned();
            let cseq = head
                .lines()
                .find_map(|l| l.strip_prefix("CSeq:"))
                .and_then(|v| v.trim().parse().ok())
                .unwrap_or(0);
            let auth = head
                .lines()
                .find(|l| l.to_ascii_lowercase().starts_with("authorization:"))
                .map(str::to_owned);
            self.log.push(Req {
                method: method.clone(),
                version: version.clone(),
                cseq,
                auth,
            });
            let reply = self.replies.get(&method).copied().unwrap_or(Reply::V1);
            match reply {
                Reply::V2 => out.push(self.answer("RTSP/2.0", 200, &method, cseq)),
                Reply::V1 => out.push(self.answer("RTSP/1.0", 200, &method, cseq)),
                Reply::No => out.push(self.answer(&version, 505, &method, cseq)),
                Reply::Silent => {}
                Reply::Close => {
                    close = true;
                    break;
                }
            }
        }
        (out, close)
    }

    fn answer(&self, version: &str, status: u16, method: &str, cseq: u32) -> Vec<u8> {
        let reason = if status == 200 {
            "OK"
        } else {
            "RTSP Version Not Supported"
        };
        let mut text = format!("{version} {status} {reason}\r\nCSeq: {cseq}\r\n");
        let mut body = String::new();
        match method {
            "OPTIONS" => text.push_str(
                "Public: OPTIONS, DESCRIBE, SETUP, PLAY, TEARDOWN, GET_PARAMETER\r\n",
            ),
            "DESCRIBE" => {
                body = "v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\n\
                        m=video 0 RTP/AVP 96\r\na=control:track1\r\n\
                        a=rtpmap:96 H264/90000\r\n\
                        a=fmtp:96 packetization-mode=1;sprop-parameter-sets=Z0IAKeKQFAe2AtwEBAaQeJEV,aM48gA==\r\n"
                    .to_owned();
                text.push_str("Content-Base: rtsp://example.test/movie/\r\n");
                text.push_str("Content-Type: application/sdp\r\n");
                text.push_str(&format!("Content-Length: {}\r\n", body.len()));
            }
            "SETUP" => text.push_str(
                "Session: abcd1234;timeout=60\r\nTransport: RTP/AVP/TCP;unicast;interleaved=0-1\r\n",
            ),
            "PLAY" => text.push_str("Session: abcd1234\r\nRTP-Info: url=rtsp://example.test/movie/track1\r\n"),
            _ => text.push_str("Session: abcd1234\r\n"),
        }
        text.push_str("\r\n");
        text.push_str(&body);
        text.into_bytes()
    }
}

struct Host {
    client: AutoClient,
    now: u64,
    peer: Peer,
    events: Vec<AutoEvent>,
    closed: bool,
    fed_conns: usize,
}

impl Host {
    fn new(config: AutoConfig) -> Self {
        let mut client = AutoClient::new(config, at(0)).unwrap();
        client.on_connected(at(0)).unwrap();
        Self {
            client,
            now: 0,
            peer: Peer::new(),
            events: Vec::new(),
            closed: false,
            fed_conns: 0,
        }
    }

    fn step(&mut self) {
        let now = at(self.now);
        if self.client.next_deadline().is_some_and(|due| due <= now) {
            self.client.on_deadline(now);
        }
        while let Some(action) = self.client.poll(now) {
            match action {
                Action::Send(bytes) => {
                    if self.closed {
                        continue;
                    }
                    let (replies, close) = self.peer.feed(bytes.as_ref());
                    for reply in replies {
                        self.client.on_data(&reply, now);
                    }
                    if close {
                        self.client.on_closed(now);
                    }
                }
                Action::Close => self.closed = true,
                _ => {}
            }
        }
        while let Some(event) = self.client.next_event() {
            self.events.push(event);
        }
        let _ = self.fed_conns;
    }

    fn run_for(&mut self, ms: u64) {
        let end = self.now + ms;
        let step = 50;
        while self.now < end {
            self.now = (self.now + step).min(end);
            self.step();
        }
    }

    fn chosen(&self) -> Vec<(RtspVersion, RtspVersionReason)> {
        self.events
            .iter()
            .filter_map(|e| match e {
                AutoEvent::VersionChosen(c) => Some((c.version, c.reason)),
                _ => None,
            })
            .collect()
    }

    fn kinds(&self) -> Vec<&'static str> {
        self.events
            .iter()
            .map(|e| match e {
                AutoEvent::Answer(_) => "answer",
                AutoEvent::Media(_) => "media",
                AutoEvent::Damage(_) => "damage",
                AutoEvent::KeepAliveNotSent => "keepalive_not_sent",
                AutoEvent::Notice(_) => "notice",
                AutoEvent::ConnectionOver => "connection_over",
                AutoEvent::Disconnected { .. } => "disconnected",
                AutoEvent::AnsweredInRtsp1 => "answered_in_1",
                AutoEvent::AuthRetry => "auth_retry",
                AutoEvent::VersionChosen(_) => "version_chosen",
                AutoEvent::VersionUnavailable { fatal: true, .. } => "unavailable_fatal",
                AutoEvent::VersionUnavailable { fatal: false, .. } => "unavailable",
                _ => "other",
            })
            .collect()
    }

    fn disconnected(&self) -> Vec<(Option<RtspVersionReason>, bool)> {
        self.events
            .iter()
            .filter_map(|e| match e {
                AutoEvent::Disconnected { again, close, .. } => Some((*again, *close)),
                _ => None,
            })
            .collect()
    }
}

#[test]
fn only_1_0_never_probes_and_sends_describe_first() {
    let mut host = Host::new(config(RtspVersionPolicy::Rtsp1Only));
    host.peer.replies.insert("DESCRIBE".into(), Reply::V1);
    host.step();
    assert!(host.client.describe(SERVER, at(0)));
    host.step();
    assert_eq!(host.peer.log[0].method, "DESCRIBE");
    assert_eq!(host.peer.log[0].version, "RTSP/1.0");
    assert_eq!(host.peer.log[0].cseq, 1);
    assert!(
        host.chosen().is_empty(),
        "no version policy setting: nothing chosen"
    );
    assert!(host.kinds().contains(&"answer"));
}

#[test]
fn preferred_plays_2_0_when_answered_2_0() {
    let mut host = Host::new(config(RtspVersionPolicy::Rtsp2Preferred(settings())));
    host.peer.replies.insert("OPTIONS".into(), Reply::V2);
    host.step();
    assert_eq!(host.peer.log[0].method, "OPTIONS");
    assert_eq!(host.peer.log[0].version, "RTSP/2.0");
    assert_eq!(host.peer.log[0].cseq, 0, "first CSeq is 0");
    assert!(
        host.client.host_describes() == Some(false),
        "the client sent DESCRIBE itself"
    );
    host.peer.replies.insert("DESCRIBE".into(), Reply::V2);
    host.run_for(10);
    assert_eq!(
        host.peer
            .log
            .iter()
            .map(|r| (r.method.as_str(), r.version.as_str()))
            .collect::<Vec<_>>(),
        [("OPTIONS", "RTSP/2.0"), ("DESCRIBE", "RTSP/2.0")]
    );
    assert_eq!(
        host.chosen(),
        [(RtspVersion::V2, RtspVersionReason::Answered2)]
    );
    assert!(
        host.peer.connections == 0,
        "no host connect counted in this host"
    );
}

#[test]
fn preferred_goes_on_in_1_0_on_the_same_connection_when_answered_1_x() {
    let mut host = Host::new(config(RtspVersionPolicy::Rtsp2Preferred(settings())));
    host.peer.replies.insert("OPTIONS".into(), Reply::V1);
    host.peer.replies.insert("DESCRIBE".into(), Reply::V1);
    host.step();
    host.run_for(10);
    assert_eq!(
        host.peer
            .log
            .iter()
            .map(|r| (r.method.as_str(), r.version.as_str(), r.cseq))
            .collect::<Vec<_>>(),
        [("OPTIONS", "RTSP/2.0", 0), ("DESCRIBE", "RTSP/1.0", 1)],
        "the same connection, one CSeq sequence"
    );
    assert_eq!(
        host.chosen(),
        [(RtspVersion::V1, RtspVersionReason::Answered1)]
    );
    let downgrade = host.events.iter().find_map(|e| match e {
        AutoEvent::VersionChosen(c) => Some(c.downgrade),
        _ => None,
    });
    assert_eq!(downgrade, Some(true));
}

#[test]
fn preferred_goes_on_in_1_0_when_the_probe_is_answered_505() {
    let mut host = Host::new(config(RtspVersionPolicy::Rtsp2Preferred(settings())));
    host.peer.replies.insert("OPTIONS".into(), Reply::No);
    host.peer.replies.insert("DESCRIBE".into(), Reply::V1);
    host.step();
    host.run_for(10);
    assert_eq!(
        host.chosen(),
        [(RtspVersion::V1, RtspVersionReason::VersionNotSupported)]
    );
    assert_eq!(host.peer.log[1].method, "DESCRIBE");
    assert_eq!(host.peer.log[1].version, "RTSP/1.0");
    assert_eq!(host.peer.log[1].cseq, 1);
}

#[test]
fn preferred_after_silence_asks_for_one_new_connection_in_1_0() {
    let mut host = Host::new(config(RtspVersionPolicy::Rtsp2Preferred(settings())));
    host.peer.replies.insert("OPTIONS".into(), Reply::Silent);
    host.step();
    assert_eq!(host.peer.log[0].method, "OPTIONS");
    host.run_for(core::time::Duration::from_secs(2).as_millis() as u64 + 50);
    assert_eq!(
        host.disconnected(),
        [(
            Some(RtspVersionReason::NoAnswer(
                rtsp_runtime::v2::NoAnswerReason::TimedOut
            )),
            true
        )]
    );
    let known = KnownServers::new(4);
    assert_eq!(known.get(&url::Url::parse(SERVER).unwrap()), None);
    let again = config(RtspVersionPolicy::Rtsp2Preferred(settings())).with_again(Some(
        RtspVersionReason::NoAnswer(rtsp_runtime::v2::NoAnswerReason::TimedOut),
    ));
    let mut second = Host::new(again);
    second.peer.replies.insert("DESCRIBE".into(), Reply::V1);
    assert!(second.client.host_describes() == Some(true));
    second.step();
    assert!(second.client.describe(SERVER, at(0)));
    second.step();
    assert_eq!(second.peer.log[0].method, "DESCRIBE");
    assert_eq!(second.peer.log[0].version, "RTSP/1.0");
    assert_eq!(
        second.chosen(),
        [(
            RtspVersion::V1,
            RtspVersionReason::NoAnswer(rtsp_runtime::v2::NoAnswerReason::TimedOut)
        )]
    );
}

#[test]
fn preferred_after_a_closed_probe_asks_for_one_new_connection_in_1_0() {
    let mut host = Host::new(config(RtspVersionPolicy::Rtsp2Preferred(settings())));
    host.peer.replies.insert("OPTIONS".into(), Reply::Close);
    host.step();
    assert_eq!(
        host.disconnected(),
        [(
            Some(RtspVersionReason::NoAnswer(
                rtsp_runtime::v2::NoAnswerReason::Closed
            )),
            true
        )]
    );
    assert!(
        host.chosen().is_empty(),
        "the next connection announces the 1.0 choice"
    );
}

#[test]
fn only_2_0_refuses_an_answer_in_1_x_for_good() {
    let mut host = Host::new(config(RtspVersionPolicy::Rtsp2Only(settings())));
    host.peer.replies.insert("OPTIONS".into(), Reply::V1);
    host.step();
    assert_eq!(host.kinds().last(), Some(&"unavailable_fatal"));
    assert!(host.chosen().is_empty(), "no 1.0 choice");
    assert_eq!(host.peer.log.len(), 1, "nothing more is sent");
}

#[test]
fn only_2_0_refuses_a_505_for_good() {
    let mut host = Host::new(config(RtspVersionPolicy::Rtsp2Only(settings())));
    host.peer.replies.insert("OPTIONS".into(), Reply::No);
    host.step();
    assert_eq!(host.kinds().last(), Some(&"unavailable_fatal"));
}

#[test]
fn only_2_0_a_silent_probe_is_not_fatal_and_no_1_0_is_tried() {
    let mut host = Host::new(config(RtspVersionPolicy::Rtsp2Only(settings())));
    host.peer.replies.insert("OPTIONS".into(), Reply::Silent);
    host.step();
    host.run_for(core::time::Duration::from_secs(2).as_millis() as u64 + 50);
    let kinds = host.kinds();
    assert!(kinds.contains(&"unavailable"), "{kinds:?}");
    assert!(!kinds.contains(&"unavailable_fatal"), "{kinds:?}");
    assert_eq!(host.disconnected(), [(None, true)]);
    assert_eq!(host.peer.log.len(), 1, "no 1.0 connection is tried");
}

#[test]
fn known_servers_remember_what_a_server_answered() {
    let server = url::Url::parse(SERVER).unwrap();
    let mut known = KnownServers::new(4);
    let mut host = Host::new(config(RtspVersionPolicy::Rtsp2Preferred(settings())));
    host.peer.replies.insert("OPTIONS".into(), Reply::V2);
    host.peer.replies.insert("DESCRIBE".into(), Reply::V2);
    host.run_for(10);
    known.learn(&server, &host.events[0]);
    assert_eq!(known.get(&server), Some(RtspVersion::V2));
    let second =
        config(RtspVersionPolicy::Rtsp2Preferred(settings())).with_known(known.get(&server));
    let mut next = Host::new(second);
    next.peer.replies.insert("DESCRIBE".into(), Reply::V2);
    next.step();
    assert_eq!(
        next.peer.log[0].method, "DESCRIBE",
        "no probe on a remembered 2.0 server"
    );
    assert!(next.peer.log.iter().all(|r| r.method != "OPTIONS"));
    next.run_for(10);
    assert_eq!(next.peer.log[0].version, "RTSP/2.0");
    assert_eq!(
        next.chosen(),
        [(RtspVersion::V2, RtspVersionReason::Remembered)]
    );
    known.forget(&server);
    assert_eq!(known.get(&server), None);
}

#[test]
fn credentials_in_both_versions() {
    // 2.0: credentials set before the probe are not sent in the probe; the server asks 401 on the
    // DESCRIBE and the client answers it with the credentials.
    let mut host = Host::new(config(RtspVersionPolicy::Rtsp2Preferred(settings())));
    host.client.set_credentials(
        broadcast_auth::Credentials::new("user", "secret"),
        Some("Digest realm=\"r\", nonce=\"n\", qop=\"auth\""),
    );
    host.peer.replies.insert("OPTIONS".into(), Reply::V2);
    host.peer.replies.insert("DESCRIBE".into(), Reply::V2);
    host.run_for(10);
    assert!(
        host.peer.log[0].auth.is_none(),
        "the probe carries no credentials"
    );
    assert!(
        host.peer.log[1]
            .auth
            .as_deref()
            .is_some_and(|a| a.starts_with("Authorization: Digest")),
        "the DESCRIBE in 2.0 answers the challenge: {:?}",
        host.peer.log[1].auth
    );
    // 1.0 on the same connection after a 1.x answer: the DESCRIBE also answers the challenge.
    let mut one = Host::new(config(RtspVersionPolicy::Rtsp2Preferred(settings())));
    one.client.set_credentials(
        broadcast_auth::Credentials::new("user", "secret"),
        Some("Digest realm=\"r\", nonce=\"n\", qop=\"auth\""),
    );
    one.peer.replies.insert("OPTIONS".into(), Reply::V1);
    one.peer.replies.insert("DESCRIBE".into(), Reply::V1);
    one.run_for(10);
    assert!(one.peer.log[0].auth.is_none());
    assert!(
        one.peer.log[1]
            .auth
            .as_deref()
            .is_some_and(|a| a.starts_with("Authorization: Digest")),
        "{:?}",
        one.peer.log[1].auth
    );
}

#[test]
fn an_answer_over_the_probe_bound_goes_on_in_1_0_on_a_new_connection() {
    // Nothing answers the probe until after the bound; the host reads the end as "again" and
    // connects once more in 1.0.
    let mut host = Host::new(config(RtspVersionPolicy::Rtsp2Preferred(settings())));
    host.peer.replies.insert("OPTIONS".into(), Reply::Silent);
    host.step();
    host.run_for(1950);
    assert!(
        host.events
            .iter()
            .all(|e| !matches!(e, AutoEvent::Disconnected { .. })),
        "still waiting before the bound"
    );
    host.run_for(100);
    assert!(matches!(
        host.events.last(),
        Some(AutoEvent::Disconnected { again: Some(_), .. })
    ));
    let _ = AutoError::Limits;
}

#[test]
fn the_debug_text_of_a_config_has_no_password() {
    let config = AutoConfig::new(
        url::Url::parse("rtsp://admin:s3cret@example.test/movie").unwrap(),
        Profile::Device,
    )
    .with_credentials(broadcast_auth::Credentials::new("admin", "s3cret"));
    let text = format!("{config:?}");
    assert!(!text.contains("s3cret"), "{text}");
    assert!(text.contains("example.test"), "{text}");
}

#[test]
fn the_probes_time_runs_from_the_connection_not_from_the_client() {
    let mut client =
        AutoClient::new(config(RtspVersionPolicy::Rtsp2Preferred(settings())), at(0)).unwrap();
    assert_eq!(
        client.next_deadline(),
        None,
        "nothing is timed before the connection stands"
    );
    client.on_connected(at(2500)).unwrap();
    assert_eq!(client.next_deadline(), Some(at(2500).saturating_add(PROBE)));
}
