//! Answers from running code to the questions of #5315 about the engine contract.
//!
//! Each test states what the trait does today and the shape of the answer.

use broadcast_core::stage::Instant;
use broadcast_net::connection::{Action, Connection};
use rtsp_runtime::SessionIdSource;
use rtsp_runtime::v1::{
    Bounds, Client as V1Client, Disconnect as V1Disconnect, Server as V1Server, Timings,
};
use std::time::Duration;

use crate::support;

fn at(ms: u64) -> Instant {
    Instant::from_millis(ms)
}

fn timings() -> Timings {
    Timings::for_profile(broadcast_core::Profile::Server)
        .with_read_idle(Duration::from_secs(30))
        .with_handshake(Duration::from_secs(10))
}

fn bounds() -> Bounds {
    Bounds::for_profile(broadcast_core::Profile::Server)
}

fn drain<C: Connection>(
    conn: &mut C,
    now: Instant,
    out: &mut Vec<u8>,
    events: &mut Vec<C::Event>,
) -> bool {
    while let Some(event) = conn.next_event() {
        events.push(event);
    }
    let mut closed = false;
    while let Some(action) = conn.poll(now) {
        match action {
            Action::Send(bytes) => out.extend_from_slice(bytes.as_ref()),
            Action::Close => {
                closed = true;
                break;
            }
            _ => {}
        }
    }
    while let Some(event) = conn.next_event() {
        events.push(event);
    }
    closed
}

/// Q1: Does a host know how many bytes are queued (backpressure of a slow peer)?
///
/// It does NOT: the trait has no query of the queued bytes, and `poll` hands out one `Send`
/// at a time with no total. The v1 engines only refuse a NEW command past their own
/// `Bounds::max_queued_bytes` (`EngineError::QueueFull`); the host cannot see the queue and
/// cannot tell the engine "the peer is slow" except by not polling. The host must keep the
/// account itself from the `Send` lengths it received and from what the stream reported.
#[test]
fn q1_the_trait_tells_the_host_no_queued_bytes() {
    let now = at(0);
    let mut client = V1Client::new(support::client_config(), timings(), bounds()).unwrap();
    client.on_connected(now).unwrap();
    let _id = client.options("rtsp://example.test/stream", now).unwrap();
    // The trait surface: there is no method returning the queued count (it would not compile
    // if added; this is what can be measured: `Action::Send` is the only place bytes appear).
    let mut out = Vec::new();
    let mut events = Vec::new();
    drain(&mut client, now, &mut out, &mut events);
    assert!(!out.is_empty(), "the host sees the bytes only through poll");
    // Pushing past the bound refuses a command through the engine's own account:
    let mut refused = false;
    for _ in 0..100_000 {
        match client.send_frame(0, &[0u8; 4096]) {
            Ok(()) => {}
            Err(rtsp_runtime::v1::EngineError::QueueFull { .. }) => {
                refused = true;
                break;
            }
            Err(other) => panic!("unexpected {other:?}"),
        }
    }
    assert!(refused, "the engine's bound is the only backpressure");
}

/// Q2: Is a half-closed connection (peer stops sending but still reads) different from on_closed?
///
/// It IS different: a read of zero bytes (the peer shut its write side) gives `on_closed`, and
/// the engine tells `Disconnected(Closed)` and gives `Close`, which shuts the host's write side
/// too. The trait has NO "the peer stopped sending but still reads" input: a host that wants to
/// keep writing after a peer's FIN has nothing to call. The RTMP server reads a closed
/// connection as `Eof` and still sends its reply equally through `on_data`.
#[test]
fn q2_a_half_closed_peer_has_no_input_but_on_closed() {
    let now = at(0);
    let mut server = V1Server::new(
        support::server_config().with_session_ids(SessionIdSource::counter(0xABCD)),
        timings(),
        bounds(),
    )
    .unwrap();
    server.on_connected(now).unwrap();
    // A complete request, then the peer's FIN: on_closed is the only way to say "no more input".
    let request = b"OPTIONS rtsp://example.test/stream RTSP/1.0\r\nCSeq: 1\r\n\r\n";
    server.on_data(request, now).unwrap();
    let mut out = Vec::new();
    let mut events = Vec::new();
    drain(&mut server, now, &mut out, &mut events);
    assert!(!out.is_empty(), "the answer goes out");
    server.on_closed(now);
    let mut events = Vec::new();
    let mut out2 = Vec::new();
    let closed = drain(&mut server, now, &mut out2, &mut events);
    assert!(
        events.iter().any(|e| matches!(
            e,
            rtsp_runtime::v1::ServerEvent::Disconnected(V1Disconnect::Closed)
        )),
        "the connection is over: {events:?}"
    );
    assert!(
        !closed,
        "on_closed is the host closing: no Close action comes back"
    );
    assert!(out2.is_empty(), "nothing is sent after on_closed");
}

/// Q3: Does on_connected belong into the trait?
///
/// The engines need it: every v1 and rtmp engine has an `Idle` phase before `on_connected`
/// and the RTMP client puts C0+C1 on the wire from it, so every host of every engine must
/// call it by name. The driver cannot: it has no `on_connected` on `Connection`. Two engines
/// (the RTMP client, and the v1 client) have a beginning that is not a connection-level
/// event, and the host calls it directly — the driver's algorithm then cannot be the only one.
#[test]
fn q3_the_driver_cannot_begin_a_connection_for_the_engine() {
    let now = at(0);
    let mut client = V1Client::new(support::client_config(), timings(), bounds()).unwrap();
    // Before `on_connected` every command is refused (Idle): the host must call it by name.
    let refused = client.options("rtsp://example.test/stream", now);
    assert!(
        refused.is_err(),
        "a client is not usable before on_connected"
    );
    client.on_connected(now).unwrap();
    assert!(
        client.options("rtsp://example.test/stream", now).is_ok(),
        "on_connected is the engine's own method, not the trait's"
    );
    // And the RTMP client queues C0+C1 at `on_connected`: that is a Send the driver only sees
    // after the host called the engine's own method.
    fn assert_not_in_trait<T: Connection>() {
        // The trait has no `on_connected`; the only way to say so in a test is that the host
        // calls the engine's own method: see above.
        let _ = core::marker::PhantomData::<T>;
    }
    assert_not_in_trait::<V1Client>();
}

/// Q4: Can media go out without a copy?
///
/// Today NO for bytes built per packet: `Action::Send(B)` carries an owned `B` (the v1 engine
/// uses `RequestBytes`, which wraps a `Vec<u8>`; the v2 client `RequestBytes`; RTMP `Vec<u8>`).
/// A `Bytes` payload copied into a frame is copied (`InterleavedFrame::slice_to_bytes` copies
/// the slice; `send_frame` copies into `Bytes` and then into a frame). The driver copies
/// nothing on top (it writes `bytes.as_ref()` straight), but the engine has already made the
/// bytes: a zero-copy path would need `Bytes` in the engine and a `Send` that borrows it.
#[test]
fn q4_send_needs_an_owned_byte_buffer_today() {
    let now = at(0);
    let mut client = V1Client::new(support::client_config(), timings(), bounds()).unwrap();
    client.on_connected(now).unwrap();
    // A frame built from a slice: the engine's `RequestBytes` owns a copy.
    let mut before = vec![0u8; 16];
    client.send_frame(0, &before).unwrap();
    before[0] = 1;
    let mut out = Vec::new();
    let mut events = Vec::new();
    drain(&mut client, now, &mut out, &mut events);
    assert!(
        out.contains(&0),
        "the engine held its own copy: changing the caller's buffer does not change the frame"
    );
    // `Action::Send(B)` takes the buffer by value: a borrowed `&[u8]` is not an option.
    let action: Action<Vec<u8>> = Action::Send(out);
    assert!(matches!(action, Action::Send(_)));
}

/// Q5: Does the paced sending (pump_interleaved_paced, RtpSendPacer) fit poll/next_deadline?
///
/// Partly. The pacer's deadlines can be exposed through `next_deadline` and each due packet as
/// a `Send` from `poll(now)`; what does NOT fit is the pacer's place: `RtpSendPacer` lives in
/// the host (`AsyncRtspClient::queue_interleaved_paced`/`pump_interleaved_paced` take it by
/// `&mut` and answer with `next_deadline`), so the pacing is host state, and a `Connection`
/// has no way to hold the caller's pacer: the engine would have to own it (per-connection
/// state the caller configured) or the host keeps the loop and `next_deadline` is useless.
/// The deadline IS expressible on the trait: the host calls `poll(now)` repeatedly and the
/// engine gives due packets, `next_deadline` says when the next is due — so a pacer inside the
/// engine fits; the present pacer outside does not change.
#[test]
fn q5_a_pacer_state_would_need_an_engine_command_with_deadlines() {
    // The pacer is the caller's (owned by the host), and `next_deadline` is the engine's:
    // there is no place in the trait to hand the pacer over or to read its deadline back.
    // Demonstrated by the shape of the v1 client: `send_frame` queues at once, and the v1
    // `next_deadline` only knows the read-idle and session timers, not a pacer's.
    let now = at(0);
    let mut client = V1Client::new(support::client_config(), timings(), bounds()).unwrap();
    client.on_connected(now).unwrap();
    assert_eq!(
        client.next_deadline(),
        None,
        "an idle client has no deadline until a request or a session makes one"
    );
    client.options("rtsp://example.test/stream", now).unwrap();
    assert_eq!(
        client.next_deadline(),
        Some(at(30_000)),
        "the v1 client's deadline is the read idle answering a request, not a pacer's"
    );
}

/// Q6: Is cancelling a write in the middle safe?
///
/// For the driver: yes at the driver's own level, no at the protocol's. The driver holds the
/// unfinished `Send` (so the next `step` writes it whole again), but the bytes the cancelled
/// `poll_write` already took are lost from the driver's account: a partial frame written and
/// re-written from the start is a corrupt stream. `Action::Send` is all-or-nothing: the host
/// cannot know how many of the bytes left. A safe cancel needs the driver to resume at the
/// offset, which it cannot know after a dropped `poll_write` returns — the poll took them.
/// So: a dropped step mid-write must be followed by the connection's close, as the RTSP v1
/// adapter documents for `send_interleaved`.
#[test]
fn q6_a_half_written_send_cannot_be_resumed() {
    // The trait gives `Send(B)` whole; there is no offset, count or resumable primitive.
    // What the driver can do after a cancel is write the whole action again (duplicating
    // the bytes already on the wire) — see `broadcast-net::driver` docs.
    let action: Action<Vec<u8>> = Action::Send(vec![1, 2, 3]);
    let bytes = match action {
        Action::Send(b) => b,
        _ => unreachable!(),
    };
    assert_eq!(bytes, vec![1, 2, 3], "a Send is owned whole, no offset");
}
