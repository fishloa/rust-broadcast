//! `rtmp_push` to an `rtmps://` target (#5248): the whole connection runs over
//! TLS with the server's certificate verified, or nothing of RTMP is sent.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use rtmp_runtime::target::RtmpTarget;
use rtsp_runtime::tls::{TlsClientConfig, TlsServerConfig};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;

use super::damaged_archive_start::Origin;
use super::push_rtmp_reads::{Script, Stats, serve_connection};
use super::push_rtsps::{
    GUARD, PASSWORD, Recorded, STREAM_KEY, USER, Wire, assert_no_second_connection,
    assert_only_tls, certificate,
};
use crate::push::rtmp::RtmpConnectError;
use crate::push::{PushTransport, RtmpPushError, RtmpTransport, RtmpTransportConfig, drive_push};

const VIDEO_MESSAGE: [u8; 6] = [0x17, 0x01, 0, 0, 0, 0xAA];

async fn listen() -> (TcpListener, String) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let url = format!("rtmps://{USER}:{PASSWORD}@localhost:{port}/live/{STREAM_KEY}");
    (listener, url)
}

fn config(url: &str, tls: Option<TlsClientConfig>) -> RtmpTransportConfig {
    let mut config = RtmpTransportConfig::new(
        RtmpTarget::parse(url).unwrap(),
        crate::source::default_timeouts(),
    );
    config.tls = tls;
    config
}

#[tokio::test]
async fn an_rtmps_push_publishes_over_tls_and_answers_pings_while_it_is_silent() {
    const ANSWERS: usize = 5;
    let (server, trust) = certificate("localhost");
    let (listener, url) = listen().await;
    let wire = Wire::default();
    let recorded = Arc::clone(&wire);
    let stats = Arc::new(Stats::default());
    let seen = Arc::clone(&stats);
    let serving = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let tcp = Recorded {
            tcp,
            wire: recorded,
        };
        let tls = rtsp_runtime::tls::accept(tcp, &server).await.unwrap();
        let script = Script::pinging(Duration::from_millis(20));
        serve_connection(tls, script, seen, 0).await;
    });
    let config = config(&url, Some(trust));
    let mut push = tokio::time::timeout(GUARD, RtmpTransport::connect(&url, &config))
        .await
        .expect("connect must not hang")
        .expect("publishes");
    push.send(&VIDEO_MESSAGE).await.expect("send");
    let answered = async {
        while stats.pongs.load(Ordering::SeqCst) < ANSWERS
            || stats.media_bytes.load(Ordering::SeqCst) < VIDEO_MESSAGE.len()
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::select! {
        ended = push.service() => panic!("a healthy connection ended: {ended:?}"),
        answered = tokio::time::timeout(GUARD, answered) => answered.expect("media and answers"),
    }
    assert_only_tls(&wire);
    serving.abort();
}

async fn refused(tls: Option<TlsClientConfig>, server: TlsServerConfig) -> String {
    let (listener, url) = listen().await;
    let wire = Wire::default();
    let recorded = Arc::clone(&wire);
    let accepting = async {
        let (tcp, _) = listener.accept().await.unwrap();
        let tcp = Recorded {
            tcp,
            wire: recorded,
        };
        let mut decrypted = Vec::new();
        if let Ok(mut tls) = rtsp_runtime::tls::accept(tcp, &server).await {
            let _ = tls.read_to_end(&mut decrypted).await;
        }
        decrypted
    };
    let config = config(&url, tls);
    let (connected, decrypted) = tokio::time::timeout(GUARD, async {
        tokio::join!(RtmpTransport::connect(&url, &config), accepting)
    })
    .await
    .expect("a refused certificate ends the connect");
    let Err(RtmpPushError::Connect(RtmpConnectError::Tls(error))) = connected else {
        panic!("the certificate must be refused: {connected:?}");
    };
    assert!(decrypted.is_empty(), "no RTMP byte inside TLS either");
    assert_only_tls(&wire);
    assert_no_second_connection(&listener).await;
    crate::error::with_causes(&error)
}

#[tokio::test]
async fn an_untrusted_certificate_and_one_for_another_host_are_refused() {
    let (server, _) = certificate("localhost");
    let cause = refused(None, server).await;
    assert!(cause.contains("certificate"), "{cause}");

    let (server, trust) = certificate("other.example");
    let cause = refused(Some(trust), server).await;
    assert!(cause.contains("not valid for name"), "{cause}");
}

#[tokio::test]
async fn a_plain_rtmp_server_gets_no_rtmp_byte() {
    let (listener, url) = listen().await;
    let wire = Wire::default();
    let recorded = Arc::clone(&wire);
    let answering = async {
        let (tcp, _) = listener.accept().await.unwrap();
        let mut tcp = Recorded {
            tcp,
            wire: recorded,
        };
        let _ = tcp.read(&mut [0u8; 4096]).await;
        let _ = tcp.write_all(&[3u8; 1537]).await;
        let _ = tcp.read_to_end(&mut Vec::new()).await;
    };
    let config = config(&url, None);
    let (connected, ()) = tokio::time::timeout(GUARD, async {
        tokio::join!(RtmpTransport::connect(&url, &config), answering)
    })
    .await
    .expect("a peer without TLS ends the connect");
    assert!(matches!(
        connected,
        Err(RtmpPushError::Connect(RtmpConnectError::Tls(_)))
    ));
    assert_only_tls(&wire);
    assert_no_second_connection(&listener).await;
}

#[tokio::test]
async fn a_stuck_tls_handshake_ends_at_its_bound() {
    let (listener, url) = listen().await;
    let config = config(&url, None).with_timeouts(
        crate::source::default_timeouts().with_handshake(Duration::from_millis(200)),
    );
    let connected = tokio::time::timeout(GUARD, RtmpTransport::connect(&url, &config))
        .await
        .expect("the handshake bound ends the connect");
    let error = connected.expect_err("nobody answered").to_string();
    assert!(error.contains("TLS handshake timed out"), "{error}");
    drop(listener);
}

#[tokio::test]
async fn a_refused_push_logs_the_cause_and_no_secret() {
    let (server, _) = certificate("localhost");
    let (listener, url) = listen().await;
    let (log, _guard) = crate::source::damage_log_tests::capture();
    let cancel = tokio_util::sync::CancellationToken::new();
    let trunk = media_plane::trunk::Trunk::new(test_harness::plane::trunk_config());
    let config = config(&url, None);
    let push = drive_push::<RtmpTransport>(
        trunk,
        url,
        config,
        crate::config::PushFormat::Ts,
        crate::config::default_push_reconnect(),
        cancel.clone(),
    );
    let watch = async {
        let (tcp, _) = listener.accept().await.unwrap();
        let _ = rtsp_runtime::tls::accept(tcp, &server).await;
        crate::seam_tests::support::wait_until("the failure is logged", || {
            log.all_lines().concat().contains("push connect failed")
        })
        .await;
        cancel.cancel();
    };
    tokio::time::timeout(GUARD, async { tokio::join!(push, watch) })
        .await
        .expect("the push ends when cancelled");
    let text = log.all_lines().join("\n");
    assert!(text.contains("rtmps://localhost"), "{text}");
    assert!(text.contains("certificate"), "no cause named: {text}");
    for secret in [USER, PASSWORD, STREAM_KEY] {
        assert!(!text.contains(secret), "{secret} reached the log: {text}");
    }
}

/// A route's `rtmps://` push shows its state, counts and last error in the
/// admin API as every other push does.
#[tokio::test]
async fn the_admin_api_shows_a_live_push_and_one_whose_server_is_not_trusted() {
    let dir = test_fixtures::process::scratch_dir("multimux-rtmps-ca");
    let ca = dir.join("ca.pem");
    let issued = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    std::fs::write(&ca, issued.cert.pem()).unwrap();
    let server = TlsServerConfig::new(rtsp_runtime::tls::TlsIdentity::new(
        vec![issued.cert.der().to_vec()],
        issued.signing_key.serialize_der(),
    ));
    let (listener, url) = listen().await;
    let serving = tokio::spawn(async move {
        loop {
            let (tcp, _) = listener.accept().await.unwrap();
            let server = server.clone();
            tokio::spawn(async move {
                if let Ok(tls) = rtsp_runtime::tls::accept(tcp, &server).await {
                    serve_connection(tls, Script::default(), Arc::default(), 0).await;
                }
            });
        }
    });
    let route = |name: &str, ca: Option<&std::path::Path>| {
        serde_json::from_value::<crate::config::Route>(serde_json::json!({
            "name": name,
            "input": {
                "type": "file", "loop": true,
                "path": crate::support::shared_it::fixture_string("ts/h264-aac.ts"),
            },
            "outputs": ["llhls", {"rtmp_push": {"url": url, "ca_certificate_pem_file": ca}}],
        }))
        .expect("route")
    };
    let origin = Origin::start(
        vec![route("trusted", Some(&ca)), route("untrusted", None)],
        true,
    );
    let live = origin
        .push_report("trusted", |push| {
            push["state"] == "live" && push["bytes_sent"].as_u64() > Some(0)
        })
        .await;
    assert_eq!(live["kind"], "rtmp_push");
    assert!(live["units_sent"].as_u64() > Some(0), "{live}");
    let refused = origin
        .push_report("untrusted", |push| !push["last_error"].is_null())
        .await;
    let why = refused["last_error"].as_str().unwrap();
    assert!(why.contains("certificate"), "{refused}");
    assert_eq!(refused["state"], "backing_off");
    assert_eq!(refused["bytes_sent"], 0);
    for report in [live, refused] {
        for secret in [USER, PASSWORD, STREAM_KEY] {
            assert!(!report.to_string().contains(secret), "{report}");
        }
    }
    serving.abort();
}
