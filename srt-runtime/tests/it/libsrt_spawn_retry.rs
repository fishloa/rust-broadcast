//! `spawn_libsrt_ready` retries a start only when libsrt's own bind failed
//! because the port was taken (the allocation race between picking a free
//! port and the tool binding it), with the next attempt on another port, and
//! fails at once with the tool's stderr for any other early exit.

use std::net::UdpSocket;

include!("support/skip.rs");
include!("support/libsrt_spawn.rs");

type BindArgs = fn(u16) -> Vec<String>;

#[test]
fn a_taken_port_is_retried_on_another_port_for_both_bind_paths() {
    skip_unless_tools!("srt-live-transmit" => "-version");
    let ready_by_shape: [(&[&str], BindArgs); 2] = [
        (&[LIBSRT_BOUND_LINE], |port| {
            vec![
                format!("srt://:{port}?mode=listener"),
                "udp://127.0.0.1:9".to_string(),
            ]
        }),
        (&[LIBSRT_UDP_SOURCE_BOUND_LINE], |port| {
            vec![
                format!("udp://:{port}"),
                "srt://127.0.0.1:19999?mode=caller".to_string(),
            ]
        }),
    ];
    for (ready, args) in ready_by_shape {
        let held = UdpSocket::bind("0.0.0.0:0").expect("hold a port");
        let held_port = held.local_addr().expect("addr").port();
        let attempts = std::cell::RefCell::new(Vec::new());
        let (mut child, port) = spawn_libsrt_ready(ready, |port| {
            let used = if attempts.borrow().is_empty() {
                held_port
            } else {
                port
            };
            attempts.borrow_mut().push(used);
            args(used)
        });
        let _ = child.kill();
        let _ = child.wait();
        let attempts = attempts.borrow();
        assert_eq!(
            attempts[0], held_port,
            "the first start is given the taken port"
        );
        assert!(attempts.len() >= 2, "a taken port is retried: {attempts:?}");
        assert_eq!(
            attempts.last(),
            Some(&port),
            "the start that succeeded is the last one: {attempts:?}"
        );
        assert!(
            !attempts[1..].contains(&held_port),
            "the retry moved to another port: {attempts:?}"
        );
    }
}

#[test]
fn an_exit_for_another_reason_is_not_retried() {
    skip_unless_tools!("srt-live-transmit" => "-version");
    let starts = std::cell::Cell::new(0);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        spawn_libsrt_ready(&[LIBSRT_BOUND_LINE], |_port| {
            starts.set(starts.get() + 1);
            vec![
                "no-such-scheme://x".to_string(),
                "udp://127.0.0.1:9".to_string(),
            ]
        })
    }));
    assert_eq!(
        starts.get(),
        1,
        "a failure that is not a bind is not retried"
    );
    let panic = result.expect_err("an early exit that is not a bind failure fails the start");
    let message = panic
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| panic.downcast_ref::<&str>().copied())
        .unwrap_or_default();
    assert!(
        message.contains("for a reason other than a taken port"),
        "{message}"
    );
}
