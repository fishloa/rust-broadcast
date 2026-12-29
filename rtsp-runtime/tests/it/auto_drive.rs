#![cfg(all(feature = "rtsp2", feature = "tokio"))]
//! `rtsp_runtime::auto::drive::AsyncAutoClient` over a real loopback socket: a scripted peer
//! answers in 2.0 or 1.0, stays silent, or answers 1.x to the probe, and the client plays.

use std::sync::{Arc, Mutex};

use broadcast_core::Profile;
use rtsp_runtime::RtspLimits;
use rtsp_runtime::auto::drive::{AsyncAutoClient, Dial};
use rtsp_runtime::auto::version::{Rtsp2Settings, RtspVersion, RtspVersionPolicy};
use rtsp_runtime::auto::{AutoConfig, AutoEvent};
use rtsp_runtime::v1::{Bounds, Timings};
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
    AutoConfig {
        server: url::Url::parse(&format!("rtsp://127.0.0.1:{port}/stream")).unwrap(),
        tls: false,
        limits: RtspLimits::for_profile(Profile::Device),
        timings: Timings::for_profile(Profile::Device),
        bounds: Bounds::for_profile(Profile::Device),
        policy: RtspVersionPolicy::Rtsp2Preferred(
            Rtsp2Settings::preset(Profile::Device)
                .with_probe_timeout(std::time::Duration::from_millis(200)),
        ),
        known: None,
        again: None,
    }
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

async fn read_request(sock: &mut TcpStream, buf: &mut Vec<u8>) -> Option<(String, String, u32)> {
    loop {
        let end = buf.windows(4).position(|w| w == b"\r\n\r\n");
        if let Some(at) = end {
            let head: String = String::from_utf8_lossy(&buf[..at]).into_owned();
            buf.drain(..at + 4);
            let mut lines = head.lines();
            let first = lines.next().unwrap_or_default();
            let mut parts = first.split_whitespace();
            let method = parts.next().unwrap_or_default().to_owned();
            let _target = parts.next().unwrap_or_default().to_owned();
            let raw = parts.next().unwrap_or_default().to_owned();
            assert!(raw.starts_with("RTSP/"), "request line: {first:?}");
            let version = raw.trim_start_matches("RTSP/").to_owned();
            let cseq = lines
                .find_map(|l| {
                    l.strip_prefix("CSeq:")
                        .map(|v| v.trim().parse().unwrap_or(0))
                })
                .unwrap_or(0);
            return Some((method, version, cseq));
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
    seen: Arc<Mutex<Vec<(String, String, u32)>>>,
) {
    let (mut sock, _) = listener.accept().await.unwrap();
    let mut buf = Vec::new();
    while let Some((method, version, cseq)) = read_request(&mut sock, &mut buf).await {
        seen.lock()
            .unwrap()
            .push((method.clone(), version.clone(), cseq));
        let is_probe = method == "OPTIONS" && version.starts_with("2.");
        let reply = match script {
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
    let peer = tokio::spawn(scripted(listener, script, peer_seen));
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
    seen: Vec<(String, String, u32)>,
    calls: u32,
    is_2_0: bool,
}

#[tokio::test]
async fn a_2_0_server_is_played_in_2_0_with_one_connection() {
    let out = run(Script::TwoZero).await;
    assert!(out.is_2_0);
    assert_eq!(out.calls, 1);
    let versions: Vec<_> = out.seen.iter().map(|(_, v, _)| v.clone()).collect();
    assert!(versions.iter().all(|v| v.starts_with("2.")), "{versions:?}");
    assert!(
        out.events
            .iter()
            .any(|e| matches!(e, AutoEvent::VersionChosen(c) if c.version == RtspVersion::V2))
    );
    let cseqs: Vec<u32> = out.seen.iter().map(|(_, _, c)| *c).collect();
    assert!(cseqs.windows(2).all(|w| w[1] > w[0]), "{cseqs:?}");
}

#[tokio::test]
async fn a_probe_answered_505_plays_1_0_on_the_same_connection() {
    let out = run(Script::OneXToProbe).await;
    assert!(!out.is_2_0);
    assert_eq!(out.calls, 1);
    let methods: Vec<_> = out.seen.iter().map(|(m, _, _)| m.clone()).collect();
    assert_eq!(methods[0], "OPTIONS");
    assert!(methods[1..].iter().all(|m| m != "OPTIONS"), "{methods:?}");
    assert!(methods.contains(&"DESCRIBE".to_owned()), "{methods:?}");
    let cseqs: Vec<u32> = out.seen.iter().map(|(_, _, c)| *c).collect();
    assert!(cseqs.windows(2).all(|w| w[1] > w[0]), "{cseqs:?}");
}

#[tokio::test]
async fn a_silent_probe_connects_once_more_in_1_0_and_plays() {
    let out = run(Script::Silent).await;
    assert!(!out.is_2_0);
    assert_eq!(out.calls, 2, "the probe connection, then the one in 1.0");
    let methods: Vec<_> = out.seen.iter().map(|(m, _, _)| m.clone()).collect();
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
    let methods: Vec<_> = out.seen.iter().map(|(m, _, _)| m.clone()).collect();
    assert!(methods.contains(&"DESCRIBE".to_owned()), "{methods:?}");
}
