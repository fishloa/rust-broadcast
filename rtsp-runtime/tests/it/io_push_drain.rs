#![cfg(feature = "tokio")]
//! The push drain must not turn a decode error into a clean EOF, and answers the server.

use rtsp_runtime::{AsyncRtspClient, Error};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[tokio::test]
async fn a_decode_error_swallowed_by_the_push_drain_still_surfaces_as_a_parse_error() {
    let (client_io, mut server_io) = tokio::io::duplex(64 * 1024);
    let mut client = AsyncRtspClient::from_stream(
        client_io,
        crate::support::io_config().with_session(crate::support::session()),
    );
    // A message head that cannot be parsed at all: terminal, unlike junk
    // between interleaved frames, which is resynchronised over.
    server_io
        .write_all(b"RTSP/1.0 99999999999 OK\r\n\r\n")
        .await
        .unwrap();
    server_io.flush().await.unwrap();

    let _ = client.send_interleaved(0, b"rtp").await;
    let r = tokio::time::timeout(std::time::Duration::from_secs(2), client.recv_interleaved())
        .await
        .expect("recv_interleaved hung");
    assert!(
        matches!(r, Err(Error::MessageParse { .. })),
        "expected the parse error to surface, got {:?}",
        r.map(|o| o.map(|_| ()))
    );
}

/// A camera that asks whether its client is still there gets an answer, from a puller that waits
/// for media and from a pusher that only sends.
#[tokio::test]
async fn a_ping_of_the_server_is_answered_while_pulling_and_pushing() {
    const PING: &[u8] = b"OPTIONS * RTSP/1.0\r\nCSeq: 9\r\n\r\n";
    const MEDIA: &[u8] = b"$\x00\x00\x03rtp";
    for pushing in [false, true] {
        let (client_io, mut server_io) = tokio::io::duplex(64 * 1024);
        let mut client = AsyncRtspClient::from_stream(
            client_io,
            crate::support::io_config().with_session(crate::support::session()),
        );
        server_io.write_all(PING).await.unwrap();
        server_io.write_all(MEDIA).await.unwrap();
        if pushing {
            client.send_interleaved(0, b"rtp").await.unwrap();
        } else {
            let event = client.recv_interleaved().await.unwrap();
            assert!(
                matches!(event, Some(rtsp_runtime::ClientEvent::MediaData { .. })),
                "{event:?}"
            );
        }
        let mut answer = [0u8; 256];
        let read = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            server_io.read(&mut answer),
        )
        .await
        .expect("no answer")
        .unwrap();
        let answer = String::from_utf8_lossy(&answer[..read]);
        assert!(answer.starts_with("RTSP/1.0 200 OK\r\n"), "{answer}");
        assert!(answer.contains("CSeq: 9\r\n"), "{answer}");
    }
}

/// A push that keeps sending after its peer closed learns of it: `send_interleaved` on an ended
/// connection is an error, not a quiet `Ok(())` (which left a pusher sending happily into a
/// connection that was gone).
#[tokio::test]
async fn send_interleaved_on_an_ended_connection_is_an_error() {
    let (client_io, server_io) = tokio::io::duplex(64 * 1024);
    let mut client = AsyncRtspClient::from_stream(
        client_io,
        crate::support::io_config().with_session(crate::support::session()),
    );
    client
        .send_interleaved(0, b"rtp")
        .await
        .expect("a frame to an open peer");
    drop(server_io);
    let err = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let Err(error) = client.send_interleaved(0, b"rtp").await {
                return error;
            }
        }
    })
    .await
    .expect("the ended connection surfaces");
    assert!(
        matches!(&err, Error::Io { source, .. } if source.kind() == std::io::ErrorKind::UnexpectedEof),
        "a clean close of the peer is an UnexpectedEof, got {err:?}"
    );
}
