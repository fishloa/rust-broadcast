//! The present types stay as they are: the new engines of `v1` live beside `ClientSession` and
//! `ServerSession`, and only one crate-private helper (`pending_cseqs`) was added to them. This
//! pins the public surface a host of the present API relies on, so a change of behaviour there
//! shows up here as well as in the golden transcripts.

use rtsp_runtime::{
    ClientEvent, ClientSession, HandleOutcome, RtspClientConfig, RtspServerConfig, ServerEvent,
    ServerSession, Transport, TransportSpec,
};

const URI: &str = "rtsp://example.test/stream";

type ServerHandled = rtsp_runtime::Result<(Vec<u8>, Vec<ServerEvent>)>;

#[test]
fn the_present_client_session_keeps_its_shape() {
    let _: fn(RtspClientConfig) -> rtsp_runtime::Result<ClientSession> = ClientSession::new;
    let _: fn(&mut ClientSession, &str) -> rtsp_runtime::Result<Vec<u8>> = ClientSession::options;
    let _: fn(&mut ClientSession, &str) -> rtsp_runtime::Result<Vec<u8>> = ClientSession::describe;
    let _: fn(&mut ClientSession, &str, &Transport) -> rtsp_runtime::Result<Vec<u8>> =
        ClientSession::setup;
    let _: fn(&mut ClientSession, &str) -> rtsp_runtime::Result<Vec<u8>> = ClientSession::play;
    let _: fn(&mut ClientSession, &str) -> rtsp_runtime::Result<Vec<u8>> = ClientSession::pause;
    let _: fn(&mut ClientSession, &str) -> rtsp_runtime::Result<Vec<u8>> = ClientSession::teardown;
    let _: fn(&mut ClientSession, &[u8]) -> HandleOutcome = ClientSession::handle_data;
    let _: fn(&ClientSession) -> Option<broadcast_core::stage::Instant> =
        ClientSession::next_deadline;
    let _: fn(&mut ClientSession, broadcast_core::stage::Instant) -> Option<Vec<u8>> =
        |c, now| c.on_deadline(now).ok().flatten();
}

#[test]
fn the_present_server_session_keeps_its_shape() {
    let _: fn(RtspServerConfig) -> rtsp_runtime::Result<ServerSession> = ServerSession::new;
    let _: fn(&mut ServerSession, &[u8]) -> ServerHandled = ServerSession::handle_request;
    let _: fn(&ServerSession) -> rtsp_runtime::SessionState = ServerSession::state;
    let _ = ServerEvent::MediaData {
        channel: 0,
        data: Default::default(),
    };
}

#[test]
fn the_present_options_transcript_is_unchanged() {
    let mut client = crate::support::session();
    let mut server = ServerSession::new(crate::support::server_config()).expect("server");
    let req = client.options(URI).expect("options");
    assert!(req.starts_with(b"OPTIONS rtsp://example.test/stream RTSP/1.0\r\n"));
    let (resp, events) = server.handle_request(&req).expect("server");
    assert!(resp.starts_with(b"RTSP/1.0 200 OK\r\n"));
    assert!(
        events
            .iter()
            .any(|e| matches!(e, ServerEvent::RequestAccepted { .. }))
    );
    let back = client.handle_data_strict(&resp).expect("client");
    assert!(matches!(
        &back[0],
        ClientEvent::Response { status, .. } if status.code() == 200
    ));
    let transport = Transport::single(TransportSpec::rtp_avp_tcp_interleaved(0, 1));
    let req = client.setup(URI, &transport).expect("setup");
    let _ = server.handle_request(&req).expect("server");
}
