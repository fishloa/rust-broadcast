//! Sessions must stay movable between threads, and a server session shareable
//! behind an `Arc`, or neither can be run as its own task on a multi-thread
//! runtime. A `Cell`/`Rc` added later would break that silently; these fail
//! to compile instead.

use rtsp_runtime::{ClientSession, PlaySession, ServerSession};

fn assert_send<T: Send>() {}
fn assert_send_sync<T: Send + Sync>() {}

#[test]
fn sessions_can_run_as_their_own_task() {
    assert_send::<ClientSession>();
    assert_send::<PlaySession>();
}

/// Losing this trait is a breaking change, and a stored error is enough to lose it.
#[test]
fn a_client_session_can_cross_a_caught_panic() {
    fn assert_unwind_safe<T: std::panic::UnwindSafe + std::panic::RefUnwindSafe>() {}
    assert_unwind_safe::<ClientSession>();
}

#[cfg(feature = "rtsp2")]
#[test]
fn the_rtsp_2_client_can_run_as_its_own_task() {
    assert_send_sync::<rtsp_runtime::v2::Client>();
}

#[test]
fn a_server_session_can_be_shared_behind_an_arc() {
    assert_send_sync::<ServerSession>();
}

#[cfg(feature = "tokio")]
#[test]
fn the_socket_adapters_can_run_as_their_own_task() {
    use rtsp_runtime::{AsyncRtspClient, AsyncRtspServer};
    use tokio::net::TcpStream;
    assert_send::<AsyncRtspClient<TcpStream>>();
    assert_send::<AsyncRtspServer<TcpStream>>();
}
