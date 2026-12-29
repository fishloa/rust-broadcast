#![cfg(all(feature = "rtsp2", feature = "tokio"))]
//! `rtsp_runtime::auto::drive::AsyncAutoClient` over a real loopback socket: a scripted peer
//! answers in 2.0 or 1.0, stays silent, or answers 1.x to the probe, and the client plays.

use std::sync::{Arc, Mutex};

use broadcast_core::Profile;
use rtsp_runtime::auto::drive::{AsyncAutoClient, Dial};
use rtsp_runtime::auto::version::{Rtsp2Settings, RtspVersion, RtspVersionPolicy};
use rtsp_runtime::auto::{AutoConfig, AutoEvent};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const PATH: &str = "rtsp://127.0.0.1/stream";

#[derive(Clone, Copy, PartialEq, Debug)]
enum Script {
    TwoZero,
    OneZero,
    Silent,
    OneXToProbe,
}

fn config(port: u16) -> AutoConfig {
    AutoConfig::new(
        url::Url::parse(&format!("rtsp://127.0.0.1:{port}/stream")).unwrap(),
        Profile::Device,
    )
    .with_policy(RtspVersionPolicy::Rtsp2Preferred(
        Rtsp2Settings::preset(Profile::Device)
            .with_probe_timeout(std::time::Duration::from_millis(200)),
    ))
}

fn response(version: &str, status: &str, cseq: u32, extra: &str) -> Vec<u8> {
    let mut text = format!("RTSP/{version} {status} because\r\nCSeq: {cseq}\r\n");
    for line in extra.lines() {
        if !line.is_empty() {
            text.push_str(line);
            text.push_str("\r\n");
        }
    }
    text.push_str("\r\n");
    text.into_bytes()
}

#[derive(Debug, Clone)]
struct Wire {
    method: String,
    version: String,
    cseq: u32,
    target: String,
    auth: Option<String>,
}

async fn read_request(sock: &mut TcpStream, buf: &mut Vec<u8>) -> Option<Wire> {
    loop {
        let end = buf.windows(4).position(|w| w == b"\r\n\r\n");
        if let Some(at) = end {
            let head: String = String::from_utf8_lossy(&buf[..at]).into_owned();
            buf.drain(..at + 4);
            let mut lines = head.lines();
            let first = lines.next().unwrap_or_default();
            let mut parts = first.split_whitespace();
            let method = parts.next().unwrap_or_default().to_owned();
            let target = parts.next().unwrap_or_default().to_owned();
            let raw = parts.next().unwrap_or_default().to_owned();
            assert!(raw.starts_with("RTSP/"), "request line: {first:?}");
            let version = raw.trim_start_matches("RTSP/").to_owned();
            let cseq = lines
                .find_map(|l| {
                    l.strip_prefix("CSeq:")
                        .map(|v| v.trim().parse().unwrap_or(0))
                })
                .unwrap_or(0);
            let auth = head
                .lines()
                .find_map(|l| l.strip_prefix("Authorization:"))
                .map(|v| v.trim().to_owned());
            return Some(Wire {
                method,
                version,
                cseq,
                target,
                auth,
            });
        }
        let mut chunk = [0u8; 4096];
        let n = sock.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

async fn scripted(
    listener: TcpListener,
    script: Script,
    challenge: Option<&'static str>,
    seen: Arc<Mutex<Vec<Wire>>>,
) {
    let (mut sock, _) = listener.accept().await.unwrap();
    let mut buf = Vec::new();
    while let Some(request) = read_request(&mut sock, &mut buf).await {
        let Wire {
            method,
            version,
            cseq,
            ..
        } = request.clone();
        let asks_login = challenge.is_some()
            && request.auth.is_none()
            && !(method == "OPTIONS" && version.starts_with("2."));
        seen.lock().unwrap().push(request);
        let is_probe = method == "OPTIONS" && version.starts_with("2.");
        let reply = match script {
            _ if asks_login => response(
                &version,
                "401 Unauthorized",
                cseq,
                &format!("WWW-Authenticate: {}\r\n", challenge.unwrap_or_default()),
            ),
            Script::TwoZero => response(
                "2.0",
                "200 OK",
                cseq,
                "Public: DESCRIBE, SETUP, PLAY, TEARDOWN\r\n",
            ),
            Script::OneZero => response(
                "1.0",
                "200 OK",
                cseq,
                "Public: DESCRIBE, SETUP, PLAY, TEARDOWN\r\n",
            ),
            Script::Silent if is_probe => {
                tokio::time::sleep(std::time::Duration::from_millis(400)).await;
                drop(sock);
                let (next, _) = listener.accept().await.unwrap();
                sock = next;
                continue;
            }
            Script::OneXToProbe if is_probe => {
                response("1.0", "505 RTSP Version not supported", cseq, "")
            }
            Script::Silent | Script::OneXToProbe => response(
                "1.0",
                "200 OK",
                cseq,
                "Public: DESCRIBE, SETUP, PLAY, TEARDOWN\r\n",
            ),
        };
        if sock.write_all(&reply).await.is_err() {
            break;
        }
    }
}

async fn dialer(port: u16) -> (Dial<TcpStream>, Arc<Mutex<u32>>) {
    let calls = Arc::new(Mutex::new(0u32));
    let count = Arc::clone(&calls);
    let dial: Dial<TcpStream> = Box::new(move || {
        *count.lock().unwrap() += 1;
        Box::pin(async move { TcpStream::connect(("127.0.0.1", port)).await })
    });
    (dial, calls)
}

async fn run(script: Script) -> Outcome {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let peer_seen = Arc::clone(&seen);
    let peer = tokio::spawn(scripted(listener, script, None, peer_seen));
    tokio::task::yield_now().await;
    let (dial, calls) = dialer(port).await;
    let whole = tokio::time::timeout(std::time::Duration::from_secs(20), async {
        let mut client = AsyncAutoClient::connect(config(port), dial).await.unwrap();
        let answer = match client.describe(PATH).await {
            Ok(a) => a,
            Err(e) => panic!(
                "describe failed: {e}; seen so far {:?}",
                seen.lock().unwrap()
            ),
        };
        assert!(
            answer.status().is_success(),
            "describe status {}",
            answer.status().code()
        );
        let is_2_0 = client.is_2_0();
        let mut events = Vec::new();
        loop {
            match tokio::time::timeout(std::time::Duration::from_secs(3), client.next_event()).await
            {
                Ok(Ok(Some(event))) => {
                    let end = matches!(event, AutoEvent::Disconnected { .. });
                    events.push(event);
                    if end {
                        break;
                    }
                }
                Ok(Ok(None)) | Err(_) => break,
                Ok(Err(e)) => panic!("next_event: {e}"),
            }
        }
        (events, is_2_0)
    })
    .await
    .expect("the script finished in time");
    peer.abort();
    let _ = peer.await;
    Outcome {
        events: whole.0,
        seen: seen.lock().unwrap().clone(),
        calls: *calls.lock().unwrap(),
        is_2_0: whole.1,
    }
}

struct Outcome {
    events: Vec<AutoEvent>,
    seen: Vec<Wire>,
    calls: u32,
    is_2_0: bool,
}

#[tokio::test]
async fn a_2_0_server_is_played_in_2_0_with_one_connection() {
    let out = run(Script::TwoZero).await;
    assert!(out.is_2_0);
    assert_eq!(out.calls, 1);
    let versions: Vec<_> = out.seen.iter().map(|w| w.version.clone()).collect();
    assert!(versions.iter().all(|v| v.starts_with("2.")), "{versions:?}");
    assert!(
        out.events
            .iter()
            .any(|e| matches!(e, AutoEvent::VersionChosen(c) if c.version == RtspVersion::V2))
    );
    let cseqs: Vec<u32> = out.seen.iter().map(|w| w.cseq).collect();
    assert!(cseqs.windows(2).all(|w| w[1] > w[0]), "{cseqs:?}");
}

#[tokio::test]
async fn a_probe_answered_505_plays_1_0_on_the_same_connection() {
    let out = run(Script::OneXToProbe).await;
    assert!(!out.is_2_0);
    assert_eq!(out.calls, 1);
    let methods: Vec<_> = out.seen.iter().map(|w| w.method.clone()).collect();
    assert_eq!(methods[0], "OPTIONS");
    assert!(methods[1..].iter().all(|m| m != "OPTIONS"), "{methods:?}");
    assert!(methods.contains(&"DESCRIBE".to_owned()), "{methods:?}");
    let cseqs: Vec<u32> = out.seen.iter().map(|w| w.cseq).collect();
    assert!(cseqs.windows(2).all(|w| w[1] > w[0]), "{cseqs:?}");
}

#[tokio::test]
async fn a_silent_probe_connects_once_more_in_1_0_and_plays() {
    let out = run(Script::Silent).await;
    assert!(!out.is_2_0);
    assert_eq!(out.calls, 2, "the probe connection, then the one in 1.0");
    let methods: Vec<_> = out.seen.iter().map(|w| w.method.clone()).collect();
    assert_eq!(methods[0], "OPTIONS", "the probe went out first");
    assert_eq!(
        methods.last().map(String::as_str),
        Some("DESCRIBE"),
        "{methods:?}"
    );
    assert!(out.events.iter().any(|e| matches!(
        e,
        AutoEvent::VersionChosen(c) if matches!(c.reason, rtsp_runtime::auto::version::RtspVersionReason::NoAnswer(_))
    )));
}

#[tokio::test]
async fn a_1_0_server_is_played_in_1_0_on_the_same_connection() {
    let out = run(Script::OneZero).await;
    assert!(!out.is_2_0);
    assert_eq!(out.calls, 1);
    assert!(
        out.events
            .iter()
            .any(|e| matches!(e, AutoEvent::VersionChosen(c) if c.version == RtspVersion::V1))
    );
    let methods: Vec<_> = out.seen.iter().map(|w| w.method.clone()).collect();
    assert!(methods.contains(&"DESCRIBE".to_owned()), "{methods:?}");
}

const USER: &str = "admin";
const PASSWORD: &str = "s3cret";
const DIGEST: &str = "Digest realm=\"cam\", nonce=\"abc123\", qop=\"auth\"";
const BASIC: &str = "Basic realm=\"cam\"";
const BASIC_LOGIN: &str = "Basic YWRtaW46czNjcmV0";

struct Login {
    answer: Box<rtsp_runtime::auto::AutoAnswer>,
    is_2_0: bool,
    wire: Vec<Wire>,
}

async fn login(
    script: Script,
    challenge: Option<&'static str>,
    edit: impl FnOnce(AutoConfig) -> AutoConfig,
    uri: impl FnOnce(u16) -> String,
) -> Login {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let peer = tokio::spawn(scripted(listener, script, challenge, Arc::clone(&seen)));
    let (dial, _) = dialer(port).await;
    let config = edit(config(port));
    let uri = uri(port);
    let done = tokio::time::timeout(std::time::Duration::from_secs(20), async {
        let mut client = AsyncAutoClient::connect(config, dial).await.unwrap();
        let answer = client.describe(&uri).await.unwrap();
        (answer, client.is_2_0())
    })
    .await
    .expect("the script finished in time");
    peer.abort();
    let _ = peer.await;
    let wire = seen.lock().unwrap().clone();
    Login {
        answer: done.0,
        is_2_0: done.1,
        wire,
    }
}

fn plain_uri(port: u16) -> String {
    format!("rtsp://127.0.0.1:{port}/stream")
}

fn with_login(config: AutoConfig) -> AutoConfig {
    config.with_credentials(broadcast_auth::Credentials::new(USER, PASSWORD))
}

fn authorizations(wire: &[Wire], method: &str) -> Vec<Option<String>> {
    wire.iter()
        .filter(|w| w.method == method)
        .map(|w| w.auth.clone())
        .collect()
}

#[tokio::test]
async fn digest_credentials_in_the_config_answer_a_challenge_in_1_0_after_a_refused_probe() {
    let out = login(Script::OneXToProbe, Some(DIGEST), with_login, plain_uri).await;
    assert!(!out.is_2_0);
    assert!(out.answer.status().is_success());
    assert_eq!(
        authorizations(&out.wire, "OPTIONS"),
        [None],
        "the probe is anonymous"
    );
    let described = authorizations(&out.wire, "DESCRIBE");
    assert_eq!(described.len(), 2, "{described:?}");
    assert_eq!(described[0], None);
    let replay = described[1].clone().unwrap();
    assert!(
        replay.starts_with("Digest ") && replay.contains("username=\"admin\""),
        "{replay}"
    );
    assert!(!replay.contains(PASSWORD));
}

#[tokio::test]
async fn basic_credentials_in_the_config_answer_a_challenge_in_1_0_after_a_refused_probe() {
    let out = login(Script::OneXToProbe, Some(BASIC), with_login, plain_uri).await;
    assert!(!out.is_2_0);
    assert!(out.answer.status().is_success());
    assert_eq!(authorizations(&out.wire, "OPTIONS"), [None]);
    assert_eq!(
        authorizations(&out.wire, "DESCRIBE"),
        [None, Some(BASIC_LOGIN.to_owned())]
    );
}

#[tokio::test]
async fn the_connection_after_a_silent_probe_keeps_the_credentials() {
    let out = login(Script::Silent, Some(DIGEST), with_login, plain_uri).await;
    assert!(!out.is_2_0);
    assert!(out.answer.status().is_success());
    assert_eq!(authorizations(&out.wire, "OPTIONS"), [None]);
    let described = authorizations(&out.wire, "DESCRIBE");
    assert_eq!(described.len(), 2, "{described:?}");
    assert!(
        described[1]
            .as_deref()
            .is_some_and(|a| a.starts_with("Digest "))
    );
}

#[tokio::test]
async fn basic_is_withheld_in_2_0_over_plain_tcp() {
    let out = login(Script::TwoZero, Some(BASIC), with_login, plain_uri).await;
    assert!(out.is_2_0);
    assert_eq!(out.answer.status().code(), 401);
    assert_eq!(
        out.answer.withheld(),
        Some(rtsp_runtime::auto::version::RtspWithheld::InsecureConnection)
    );
    assert!(out.wire.iter().all(|w| w.auth.is_none()), "{:?}", out.wire);
}

fn userinfo_uri(port: u16) -> String {
    format!("rtsp://{USER}:{PASSWORD}@127.0.0.1:{port}/stream")
}

fn userinfo_config(config: AutoConfig) -> AutoConfig {
    let mut config = config;
    config.server = url::Url::parse(&userinfo_uri(config.server.port().unwrap())).unwrap();
    config
}

fn assert_no_userinfo_on_the_wire(wire: &[Wire]) {
    assert!(!wire.is_empty());
    for request in wire {
        assert!(
            !request.target.contains('@') && !request.target.contains(PASSWORD),
            "{request:?}"
        );
        assert_eq!(request.auth, None, "{request:?}");
    }
}

#[tokio::test]
async fn user_information_never_goes_on_the_wire_in_the_probe_nor_in_2_0() {
    let out = login(Script::TwoZero, None, userinfo_config, userinfo_uri).await;
    assert!(out.is_2_0);
    assert_no_userinfo_on_the_wire(&out.wire);
}

#[tokio::test]
async fn user_information_never_goes_on_the_wire_in_1_0() {
    let out = login(Script::OneXToProbe, None, userinfo_config, userinfo_uri).await;
    assert!(!out.is_2_0);
    assert_no_userinfo_on_the_wire(&out.wire);
}

struct PendEveryOtherWrite {
    inner: TcpStream,
    pend: bool,
}

impl tokio::io::AsyncRead for PendEveryOtherWrite {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl tokio::io::AsyncWrite for PendEveryOtherWrite {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        self.pend = !self.pend;
        if self.pend {
            cx.waker().wake_by_ref();
            return std::task::Poll::Pending;
        }
        std::pin::Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

#[tokio::test]
async fn a_call_dropped_while_a_write_waits_loses_nothing() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let peer = tokio::spawn(scripted(
        listener,
        Script::OneXToProbe,
        Some(DIGEST),
        Arc::clone(&seen),
    ));
    let dial: Dial<PendEveryOtherWrite> = Box::new(move || {
        Box::pin(async move {
            Ok(PendEveryOtherWrite {
                inner: TcpStream::connect(("127.0.0.1", port)).await?,
                pend: false,
            })
        })
    });
    let uri = plain_uri(port);
    let answer = tokio::time::timeout(std::time::Duration::from_secs(20), async {
        let mut client = AsyncAutoClient::connect(
            with_login(config(port)).with_policy(RtspVersionPolicy::Rtsp2Preferred(
                Rtsp2Settings::preset(Profile::Device)
                    .with_probe_timeout(std::time::Duration::from_secs(5)),
            )),
            dial,
        )
        .await
        .unwrap();
        let mut dropped = 0u32;
        loop {
            tokio::select! {
                biased;
                r = client.describe(&uri) => break (r.unwrap(), dropped),
                () = std::future::ready(()) => {
                    dropped += 1;
                    tokio::task::yield_now().await;
                }
            }
        }
    })
    .await
    .expect("the answer came in time");
    peer.abort();
    let _ = peer.await;
    assert!(answer.0.status().is_success());
    assert!(answer.1 > 0, "the call was dropped while a write waited");
    let wire = seen.lock().unwrap().clone();
    assert_eq!(authorizations(&wire, "DESCRIBE").len(), 2, "{wire:?}");
}

#[tokio::test]
async fn user_information_in_the_describe_uri_of_the_caller_never_goes_on_the_wire() {
    let only_1_0 =
        |config: AutoConfig| userinfo_config(config).with_policy(RtspVersionPolicy::Rtsp1Only);
    let out = login(Script::OneZero, None, only_1_0, userinfo_uri).await;
    assert!(!out.is_2_0);
    assert_eq!(out.wire.len(), 1);
    assert_eq!(out.wire[0].method, "DESCRIBE");
    assert_no_userinfo_on_the_wire(&out.wire);
}
