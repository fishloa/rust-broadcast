//! `rtsp_push` to an `rtsps://` target (#5227): the whole connection runs over
//! TLS with the server's certificate verified, or nothing of RTSP is sent.

use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use crate::push::rtsp::{RtspConnectError, RtspPushError};
use crate::push::{PushTransport, RtspTransport, RtspTransportConfig, drive_push};
use rtsp_runtime::server::ServerEvent;
use rtsp_runtime::tls::{TlsClientConfig, TlsIdentity, TlsRoots, TlsServerConfig};
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};

pub(super) const GUARD: Duration = Duration::from_secs(20);
pub(super) const USER: &str = "operator7";
pub(super) const PASSWORD: &str = "s3cretpass";
pub(super) const STREAM_KEY: &str = "STREAMKEY123";

pub(super) type Wire = Arc<Mutex<Vec<u8>>>;

pub(super) struct Recorded {
    pub(super) tcp: TcpStream,
    pub(super) wire: Wire,
}

impl AsyncRead for Recorded {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let before = buf.filled().len();
        let polled = Pin::new(&mut self.tcp).poll_read(cx, buf);
        self.wire
            .lock()
            .unwrap()
            .extend_from_slice(&buf.filled()[before..]);
        polled
    }
}

impl AsyncWrite for Recorded {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.tcp).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.tcp).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.tcp).poll_shutdown(cx)
    }
}

/// A server certificate for `name`, and the client configuration that trusts it.
pub(super) fn certificate(name: &str) -> (TlsServerConfig, TlsClientConfig) {
    let cert = rcgen::generate_simple_self_signed(vec![name.to_string()]).unwrap();
    let der = cert.cert.der().to_vec();
    (
        TlsServerConfig::new(TlsIdentity::new(
            vec![der.clone()],
            cert.signing_key.serialize_der(),
        )),
        TlsClientConfig::new(TlsRoots::Certificates(vec![der])),
    )
}

fn trusting(tls: TlsClientConfig) -> RtspTransportConfig {
    RtspTransportConfig {
        tls: Some(tls),
        ..RtspTransportConfig::default()
    }
}

async fn listen(host: &str) -> (TcpListener, String) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let url = format!("rtsps://{USER}:{PASSWORD}@{host}:{port}/live/{STREAM_KEY}");
    (listener, url)
}

pub(super) fn assert_only_tls(wire: &Wire) {
    const TLS_HANDSHAKE_RECORD: u8 = 0x16;
    let wire = wire.lock().unwrap();
    assert_eq!(wire.first(), Some(&TLS_HANDSHAKE_RECORD), "a ClientHello");
    for clear in [
        "RTSP", "rtsp", "OPTIONS", "tcUrl", "publish", PASSWORD, STREAM_KEY,
    ] {
        assert!(
            !wire.windows(clear.len()).any(|w| w == clear.as_bytes()),
            "{clear} went out in clear"
        );
    }
}

pub(super) async fn assert_no_second_connection(listener: &TcpListener) {
    let again = tokio::time::timeout(Duration::from_millis(200), listener.accept()).await;
    assert!(again.is_err(), "a failed handshake must not be retried");
}

async fn refused(config: &RtspTransportConfig, server: TlsServerConfig, host: &str) -> String {
    let (listener, url) = listen(host).await;
    let wire = Wire::default();
    let recorded = Arc::clone(&wire);
    let accepting = async {
        let (tcp, _) = listener.accept().await.unwrap();
        let tcp = Recorded {
            tcp,
            wire: recorded,
        };
        match rtsp_runtime::tls::accept(tcp, &server).await {
            Err(_) => Vec::new(),
            Ok(mut tls) => {
                let mut decrypted = Vec::new();
                let _ = tls.read_to_end(&mut decrypted).await;
                decrypted
            }
        }
    };
    let (connected, decrypted) = tokio::time::timeout(GUARD, async {
        tokio::join!(RtspTransport::connect(&url, config), accepting)
    })
    .await
    .expect("a refused certificate ends the connect");
    let Err(RtspPushError::Connect(RtspConnectError::Rtsp(error))) = connected else {
        panic!("the certificate must be refused: {connected:?}");
    };
    assert!(decrypted.is_empty(), "no RTSP byte inside TLS either");
    assert_only_tls(&wire);
    assert_no_second_connection(&listener).await;
    std::error::Error::source(&error)
        .expect("the TLS library's error")
        .to_string()
}

#[tokio::test]
async fn an_rtsps_push_publishes_over_tls_to_a_trusted_server() {
    let (server, trust) = certificate("localhost");
    let (listener, url) = listen("localhost").await;
    let wire = Wire::default();
    let recorded = Arc::clone(&wire);
    let serving = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let tcp = Recorded {
            tcp,
            wire: recorded,
        };
        let tls = rtsp_runtime::tls::accept(tcp, &server).await.unwrap();
        let mut server = rtsp_runtime::AsyncRtspServer::from_stream(
            tls,
            rtsp_runtime::RtspServerConfig::new(
                rtsp_runtime::RtspLimits::for_profile(broadcast_core::Profile::Server),
                crate::source::default_timeouts(),
            ),
        )
        .unwrap();
        loop {
            for event in server.next_request().await.unwrap().expect("a request") {
                if let ServerEvent::MediaData { data, .. } = event {
                    return data.to_vec();
                }
            }
        }
    });
    let pushed = async {
        let mut push = RtspTransport::connect(&url, &trusting(trust))
            .await
            .unwrap();
        push.setup(&[]).await.unwrap();
        let mut packet = [0xffu8; mpeg_ts::ts::TS_PACKET_SIZE];
        packet[..4].copy_from_slice(&[0x47, 0x1f, 0xff, 0x10]);
        push.send(&packet).await.unwrap();
        (packet, push)
    };
    let (packet, _push) = tokio::time::timeout(GUARD, pushed)
        .await
        .expect("publishes");
    let media = tokio::time::timeout(GUARD, serving).await.unwrap().unwrap();
    assert!(media.ends_with(&packet), "the media arrives inside TLS");
    assert_only_tls(&wire);
}

#[tokio::test]
async fn an_untrusted_certificate_is_refused_by_default() {
    let (server, _) = certificate("localhost");
    let cause = refused(&RtspTransportConfig::default(), server, "localhost").await;
    assert!(cause.contains("certificate"), "{cause}");
}

#[tokio::test]
async fn a_certificate_for_another_host_is_refused() {
    let (server, trust) = certificate("other.example");
    let cause = refused(&trusting(trust), server, "localhost").await;
    assert!(cause.contains("not valid for name"), "{cause}");
}

#[tokio::test]
async fn a_plain_rtsp_server_gets_no_rtsp_byte() {
    use tokio::io::AsyncWriteExt as _;
    let (listener, url) = listen("localhost").await;
    let wire = Wire::default();
    let recorded = Arc::clone(&wire);
    let answering = async {
        let (tcp, _) = listener.accept().await.unwrap();
        let mut tcp = Recorded {
            tcp,
            wire: recorded,
        };
        let _ = tcp.read(&mut [0u8; 4096]).await;
        let _ = tcp
            .write_all(b"RTSP/1.0 400 Bad Request\r\nCSeq: 0\r\n\r\n")
            .await;
        let mut rest = Vec::new();
        let _ = tcp.read_to_end(&mut rest).await;
    };
    let config = RtspTransportConfig::default();
    let (connected, ()) = tokio::time::timeout(GUARD, async {
        tokio::join!(RtspTransport::connect(&url, &config), answering)
    })
    .await
    .expect("a peer without TLS ends the connect");
    assert!(matches!(
        connected,
        Err(RtspPushError::Connect(RtspConnectError::Rtsp(
            rtsp_runtime::Error::Io {
                context: rtsp_runtime::IoContext::TlsHandshake,
                ..
            }
        )))
    ));
    assert_only_tls(&wire);
    assert_no_second_connection(&listener).await;
}

#[tokio::test]
async fn a_stuck_handshake_ends_at_its_bound() {
    let (listener, url) = listen("localhost").await;
    let config = RtspTransportConfig::default().with_timeouts(
        crate::source::default_timeouts().with_handshake(Duration::from_millis(200)),
    );
    let connected = tokio::time::timeout(GUARD, RtspTransport::connect(&url, &config))
        .await
        .expect("the handshake bound ends the connect");
    assert!(matches!(
        connected,
        Err(RtspPushError::Connect(RtspConnectError::Rtsp(
            rtsp_runtime::Error::Timeout {
                what: "handshake",
                ..
            }
        )))
    ));
    drop(listener);
}

#[tokio::test]
async fn a_refused_push_logs_neither_the_credentials_nor_the_stream_key() {
    let (server, _) = certificate("localhost");
    let (listener, url) = listen("localhost").await;
    let (log, _guard) = crate::source::damage_log_tests::capture();
    let cancel = tokio_util::sync::CancellationToken::new();
    let trunk = media_plane::trunk::Trunk::new(test_harness::plane::trunk_config());
    let push = drive_push::<RtspTransport>(
        trunk,
        url,
        RtspTransportConfig::default(),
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
    assert!(text.contains("rtsps://localhost"), "{text}");
    assert!(text.contains("certificate"), "no cause named: {text}");
    for secret in [USER, PASSWORD, STREAM_KEY] {
        assert!(!text.contains(secret), "{secret} reached the log: {text}");
    }
}
