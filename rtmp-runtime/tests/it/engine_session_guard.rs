//! The present types stay as they are: the new engines live beside `ClientSession` and
//! `ServerSession`, and only small crate-private helpers were added to them (role getter/setter,
//! closed state, damage policy). This pins the public surface a host of the present API relies
//! on, so a change of behaviour there shows up here as well as in the golden transcripts.

use rtmp_runtime::RtmpError;
use rtmp_runtime::client::{ClientEvent, ClientSession, RtmpClientConfig};
use rtmp_runtime::server::{RtmpServerConfig, ServerEvent, ServerSession};

type ClientHandled = Result<(Vec<u8>, Vec<ClientEvent>), RtmpError>;
type ServerHandled = Result<(Vec<u8>, Vec<ServerEvent>), RtmpError>;

fn config() -> RtmpClientConfig {
    let mut cfg = crate::support::client_config();
    cfg.app = "live".into();
    cfg.stream_key = "key".into();
    cfg.tc_url = Some("rtmp://localhost/live".into());
    cfg
}

#[test]
fn the_present_client_session_keeps_its_shape() {
    let _: fn(RtmpClientConfig) -> ClientSession = ClientSession::new;
    let _: fn(&mut ClientSession) -> Vec<u8> = ClientSession::start;
    let _: fn(&mut ClientSession, &[u8]) -> ClientHandled = ClientSession::handle_data;
    let _: fn(&ClientSession) -> bool = ClientSession::is_publishing;
    let _: fn(&ClientSession) -> u64 = ClientSession::media_bytes_received;
    let _: fn(&ClientSession) -> usize = ClientSession::pending_len;
    let _: fn(&mut ClientSession) -> Result<Vec<u8>, _> = ClientSession::close_publish;
    let _ = ServerEvent::Eof;
}

#[test]
fn the_present_server_session_keeps_its_shape() {
    let _: fn(RtmpServerConfig) -> ServerSession = ServerSession::new;
    let _: fn(&mut ServerSession, &[u8]) -> ServerHandled = ServerSession::handle_data;
    let _: fn(&ServerSession) -> u64 = ServerSession::media_bytes_received;
    let _: fn(&ServerSession) -> usize = ServerSession::pending_len;
    let _ = ClientEvent::Closed;
}

#[test]
fn the_present_publish_transcript_is_unchanged() {
    let mut client = ClientSession::new(config());
    let mut server = ServerSession::new(crate::support::server_config());
    let mut to_server = client.start();
    let mut reply_bytes = 0usize;
    for _ in 0..8 {
        let (reply, _) = server.handle_data(&to_server).expect("server");
        reply_bytes += reply.len();
        let (next, _) = client.handle_data(&reply).expect("client");
        to_server = next;
        if client.is_publishing() {
            break;
        }
    }
    assert!(client.is_publishing(), "the present client still publishes");
    assert!(reply_bytes > 0, "the present server still answers");
    let audio = client
        .send_audio(
            rtmp_runtime::ids::Timestamp::from_millis(40),
            &[0xAF, 0x01, 0x11, 0x22],
        )
        .expect("audio");
    assert!(!audio.is_empty());
    let (_, events) = server.handle_data(&audio).expect("server");
    assert!(
        events
            .iter()
            .any(|e| matches!(e, ServerEvent::Media { .. }))
    );
}
