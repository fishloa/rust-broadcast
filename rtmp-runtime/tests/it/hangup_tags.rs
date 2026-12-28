//! A publisher that writes its whole publish and hangs up at once: every media tag comes out of
//! the server adapter, also when the server's answer nobody will read is still in flight.
#![cfg(feature = "tokio")]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use broadcast_net::timeouts::Timeouts;
use rtmp_runtime::io::{RtmpConnection, RtmpServerConfig};
use rtmp_runtime::server::{RtmpServerConfig as SessionConfig, ServerEvent, ServerSession};
use tokio::io::duplex;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, DuplexStream, ReadBuf};

fn timeouts() -> Timeouts {
    Timeouts::for_profile(broadcast_core::Profile::Headend)
        .with_connect(Duration::from_secs(10))
        .with_handshake(Duration::from_secs(10))
        .with_read_idle(Duration::from_secs(30))
        .with_write(Duration::from_secs(10))
}

fn fixture() -> Option<Vec<u8>> {
    test_fixtures::require_bytes("rtmp/obs-publish.bin", "hangup_tags")
}

/// The whole publish replayed through the sans-IO session in one call: the number of media tags
/// the peer sent.
fn reference_tags(bytes: &[u8]) -> usize {
    let mut session =
        ServerSession::new(SessionConfig::for_profile(broadcast_core::Profile::Headend));
    let (_out, events) = session.handle_data(bytes).expect("a real capture parses");
    events
        .iter()
        .filter(|event| matches!(event, ServerEvent::Media { .. }))
        .count()
}

/// The stream on the server side: once `resetting` is set, writes fail as the peer reset the
/// socket, and reads (after a write was refused) see the end.
struct Peers {
    io: DuplexStream,
    resetting: Arc<AtomicBool>,
    refused: Arc<AtomicBool>,
}

impl AsyncRead for Peers {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.io).poll_read(cx, buf)
    }
}

impl AsyncWrite for Peers {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        if self.resetting.load(Ordering::SeqCst) {
            self.refused.store(true, Ordering::SeqCst);
            return std::task::Poll::Ready(Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "the publisher hung up",
            )));
        }
        std::pin::Pin::new(&mut self.io).poll_write(cx, buf)
    }

    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.io).poll_flush(cx)
    }

    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.io).poll_shutdown(cx)
    }
}

#[tokio::test]
async fn a_publisher_that_writes_everything_and_hangs_up_keeps_every_media_tag() {
    let Some(bytes) = fixture() else {
        return;
    };
    let expected = reference_tags(&bytes);
    let (mut client, server) = duplex(64 * 1024);
    let resetting = Arc::new(AtomicBool::new(false));
    let refused = Arc::new(AtomicBool::new(false));
    let stream = Peers {
        io: server,
        resetting: Arc::clone(&resetting),
        refused: Arc::clone(&refused),
    };
    let mut conn = RtmpConnection::from_stream(
        stream,
        RtmpServerConfig::new(crate::support::server_config(), timeouts()),
    );
    let writer = tokio::spawn(async move {
        client.write_all(&bytes).await.unwrap();
        drop(client);
    });
    let mut media = 0usize;
    while let Ok(Some(events)) = conn.next_events().await {
        media += events
            .iter()
            .filter(|event| matches!(event, ServerEvent::Media { .. }))
            .count();
    }
    writer.await.unwrap();
    assert_eq!(
        media, expected,
        "every media tag the publisher sent came out"
    );
    assert!(expected >= 100, "the fixture carries media: {expected}");
}

#[tokio::test(start_paused = true)]
async fn a_publisher_that_hangs_up_with_an_unread_answer_keeps_every_media_tag() {
    let Some(bytes) = fixture() else {
        return;
    };
    let expected = reference_tags(&bytes);
    let (mut client, server) = duplex(64 * 1024);
    let resetting = Arc::new(AtomicBool::new(false));
    let refused = Arc::new(AtomicBool::new(false));
    let stream = Peers {
        io: server,
        resetting: Arc::clone(&resetting),
        refused: Arc::clone(&refused),
    };
    let mut conn = RtmpConnection::from_stream(
        stream,
        RtmpServerConfig::new(crate::support::server_config(), timeouts()),
    );
    // The publisher resets its read side before the server's first answer (the handshake
    // reply), yet goes on sending the whole publish: the answer is in flight and unread, the
    // server's write fails, and what the publisher sends after that must all still be read.
    resetting.store(true, Ordering::SeqCst);
    let refused_in_test = Arc::clone(&refused);
    let writer = tokio::spawn(async move {
        let (first, rest) = bytes.split_at(1537);
        client.write_all(first).await.unwrap();
        while !refused_in_test.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        client.write_all(rest).await.unwrap();
        tokio::time::sleep(Duration::from_millis(10)).await;
        drop(client);
    });
    let mut media = 0usize;
    while let Ok(Some(events)) = conn.next_events().await {
        media += events
            .iter()
            .filter(|event| matches!(event, ServerEvent::Media { .. }))
            .count();
    }
    writer.await.unwrap();
    assert_eq!(
        media, expected,
        "every media tag the publisher sent came out"
    );
}
