//! W2b-1 Task 10 (spec §5): guards THIS crate's test harness against the two
//! failure modes the W2b-1 harness work removed —
//!
//! - **Reserve-then-rebind ports** (`reserve_tcp_addr`/`reserve_udp_addr`/
//!   `free_tcp_addr`/`free_port`). The HTTP media/admin listeners now bind
//!   `127.0.0.1:0` and hand the live listener in (`ServeRequest::with_prebound_*`); WHEP/WHIP/
//!   TS-UDP/RTMP config-driven routes consume a caller-bound listener/socket
//!   via `Config::prebound` (including file-defined routes, via
//!   `ServeRequest::with_prebound_binds`). An external `mediamtx` whose
//!   config takes a numeric port uses `test_fixtures::process::free_tcp_port`.
//!   Note this is a NAME guard, not a behavioural one: it stops a new
//!   `reserve_*` helper name from appearing, not a rebind written inline.
//! - **Bare fixed sleeps** in `tests/**` outside the files that predate this
//!   task. A NEW sleep in a NEW test file fails here, so the pattern does not
//!   creep back. The detector covers an explicit `tokio::time::sleep(` AND a
//!   bare `sleep(` made reachable by a `use …::sleep` import. (Pacing sleeps
//!   inside a sender task, and hang-guard polls, are the allowlisted
//!   exception.)
//!
//! **This is a lexical tripwire, not a proof.** Code review is the real control.

use std::fs;
use std::path::Path;

/// Port-reservation helper names that must NOT be (re)introduced.
const PORT_HELPERS: &[&str] = &[
    "fn reserve_tcp_addr",
    "fn reserve_udp_addr",
    "fn free_tcp_addr",
    "fn free_port",
];

/// Files allowed to still define a port helper, with the reason the address is
/// genuinely unobservable without it. LINE-PINNED: the marker must appear on
/// the same source line, so a NEW reserve helper added to one of these files
/// still trips the guard. No file needs one: every in-crate listener now takes
/// a caller-bound socket (`Config::prebound` / `RtmpRoute::with_listener`).
const PORT_HELPER_ALLOW: &[(&str, &str, &str)] = &[];

/// Files allowed to contain a bare `tokio::time::sleep(` / `thread::sleep(`.
/// Each predates the W2b-1 harness work; a NEW file (or a new line in a file
/// not listed here) is a failure. `wait_for_rebind`'s `yield_now` is the
/// sanctioned bounded-wait helper.
const SLEEP_ALLOW: &[&str] = &[
    // Polls the listeners of a separate program from a plain thread, with no runtime to wait on.
    "cli_webrtc.rs",
    "accept_lifecycle.rs",
    "soak_whep_peers.rs",
    "admin_api.rs",
    "dispatch_ingest.rs",
    "file_reader.rs",
    "file_route.rs",
    "glass_to_glass.rs",
    "golden_gate.rs",
    "lldash_dashjs.rs",
    "push_negotiate.rs",
    "push_rtsp.rs",
    // The RTSP push wire golden waits for the server to read RECORD's response before
    // the first media packet, so every frame is recorded under the request it
    // followed; there is no condition to poll on the client side.
    "push_rtsp_wire.rs",
    "rtsp_ingest.rs",
    // Polls the process-wide Prometheus facade: a report has no observable
    // event to await, and rendering is a snapshot.
    "damage_policy.rs",
    "server_timeouts.rs",
    "smooth_oracle.rs",
    // Retries a UDP SRT handshake until the route's listener has bound (no
    // observable bind event on the client side) and paces the publisher's
    // datagrams; both inside bounded tasks.
    "srt_ingest_route.rs",
    "ts_hls_oracle.rs",
    // The paced UDP TS sender shared by the oracle tests: a pacing sleep inside a sender
    // task (spaces the datagrams so ingest is not starved by the flood), not a wait.
    "udp_origin.rs",
    // The shared hang-guard wait and its poll pacing, extracted from these
    // same allowlisted pollers.
    "shared_it.rs",
    // The paced UDP/RTP push tests: a hang guard on the paced push and the
    // ffprobe oracle, an idle-drain window after the last datagram, and a
    // head start for ffprobe to bind its UDP receiver before the push starts
    // (no bind event to await from a child process).
    "push_udp_rtp.rs",
    // The paced HTTP origin that delivers a capture at a real-time-ish rate, hang-guard
    // polls on the playlist and admin status, and one fixed 1 s dwell proving a strict
    // route stays empty after it has reported.
    "ts_hls_idr_fallback.rs",
    "whep_egress.rs",
    // `wait_until`: a bounded condition poll (5 ms step, 5 s bound) on a
    // session counter the route updates from another task; no event to await.
    "whep_session_resource.rs",
    "whip_ingest.rs",
    "whip_session_resource.rs",
    "whip_whep_timers.rs",
    // Blocking reload test paces a segment arrival past the old 5 s cap to
    // prove the new 3-Target-Duration wait (issue #1651); no condition to await.
    "blocking_reload_deadline.rs",
    // Cold-hold test: a paused-clock publish delay (virtual time, no condition to await)
    // and a 20 ms hang-guarded poll for a file route to leave 503 once it has announced.
    "cold_playlist_hold.rs",
    // Catch-up e2e: bounded condition polls on archive/period availability.
    "catchup_e2e.rs",
    // The upload's own silence is what is tested: it must last past the takeover silence,
    // and nothing happens meanwhile that a test could await.
    "dashif_ingest_quiet.rs",
    // Outside-peer tests: bounded polls on state another process owns (a file an ffmpeg
    // writes, a mediamtx path a source has not yet announced, a port a child has not yet
    // bound) with no event the test can await; every wait has a deadline.
    "mediamtx.rs",
    "oracle_media.rs",
    "rtp_ffmpeg_route.rs",
    "rtsp_server_ffmpeg.rs",
    "webrtc_client_mediamtx.rs",
    "whep_mediamtx.rs",
];

fn test_files() -> Vec<(String, String)> {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let dir = manifest.join("tests");
    let mut out = Vec::new();
    collect(&dir, &mut out);
    out
}

fn collect(dir: &Path, out: &mut Vec<(String, String)>) {
    for entry in fs::read_dir(dir).expect("read tests dir") {
        let path = entry.expect("dir entry").path();
        if path.is_dir() {
            collect(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push((
                path.file_name()
                    .expect("file name")
                    .to_string_lossy()
                    .into_owned(),
                fs::read_to_string(&path).expect("read test file"),
            ));
        }
    }
}

#[test]
fn no_new_reserve_then_rebind_port_helpers() {
    let mut hits = Vec::new();
    for (file, src) in test_files() {
        if file == "harness_guard.rs" {
            continue;
        }
        // Line-pin: a file is only allowed a helper when its EXACT `fn …` line
        // is pinned below, so a NEW reserve helper added to an allowlisted file
        // (a second `reserve_udp_addr`) still trips the guard.
        let allowed = PORT_HELPER_ALLOW.iter().filter(|(f, ..)| f == &file);
        for (n, line) in src.lines().enumerate() {
            if line.trim_start().starts_with("//") {
                continue;
            }
            for needle in PORT_HELPERS {
                if line.contains(needle)
                    && !allowed.clone().any(|(_, marker, _)| line.contains(marker))
                {
                    hits.push(format!("{file}:{}: {}", n + 1, needle));
                }
            }
        }
    }
    assert!(
        hits.is_empty(),
        "reserve-then-rebind port helper reintroduced (bind `127.0.0.1:0` and pass the live \
         listener via `serve_*_on`, or allowlist the exact line with a reason):\n{}",
        hits.join("\n")
    );
}

#[test]
fn no_new_bare_sleeps_in_the_test_harness() {
    let mut hits = Vec::new();
    for (file, src) in test_files() {
        if file == "harness_guard.rs" || SLEEP_ALLOW.contains(&file.as_str()) {
            continue;
        }
        // A `use …::sleep` import lets a bare `sleep(..)` call evade a
        // `tokio::time::sleep(`-only scan, so detect either form.
        let imports_sleep = src.contains("use tokio::time::sleep")
            || src.contains("use std::thread::sleep")
            || src.contains("use core::time::sleep");
        for (n, line) in src.lines().enumerate() {
            if line.trim_start().starts_with("//") {
                continue;
            }
            let bare = line.contains("tokio::time::sleep(")
                || line.contains("thread::sleep(")
                || line.contains("std::thread::sleep(")
                || (imports_sleep
                    && line
                        .split(|c: char| !c.is_alphanumeric() && c != '_')
                        .any(|w| w == "sleep")
                    && line.contains("sleep("));
            if bare {
                hits.push(format!("{file}:{}: {}", n + 1, line.trim()));
            }
        }
    }
    assert!(
        hits.is_empty(),
        "a bare fixed sleep was introduced in the test harness (use a condition wait or a \
         paused clock; if it is genuinely pacing, add the file to SLEEP_ALLOW with a reason):\n{}",
        hits.join("\n")
    );
}

#[test]
fn raw_http_response_header_lookup() {
    let resp = crate::support::raw_http::Resp {
        status: 200,
        headers: vec![("content-type".to_owned(), "text/plain".to_owned())],
        body: String::new(),
    };
    assert_eq!(resp.header("content-type"), Some("text/plain"));
    assert_eq!(resp.header("missing"), None);
}

#[test]
fn external_servers_use_parent_death_watchdog() {
    let root = workspace_guards::crate_dir("multimux");
    for file in [
        root.join("tests/support/mediamtx.rs"),
        root.join("tests/it/push_rtsp.rs"),
    ] {
        let source = std::fs::read_to_string(&file).expect("read test source");
        assert!(
            source.contains("spawn_tied_to_parent"),
            "{} must spawn its server under the parent-death watchdog",
            file.display()
        );
        assert!(
            !source.contains("impl Drop for Mediamtx")
                && !source.contains("impl Drop for MediaMtx"),
            "{} must not replace KillOnDrop with a local Drop impl",
            file.display()
        );
    }
}

fn process_alive(pid: u32) -> bool {
    std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

#[test]
fn shared_test_helpers_are_reachable() {
    use crate::support::oracle_media::{
        VIDEO_TIMEBASE_HZ, assert_paced_at_25fps, fetch_segments, span, wait_for_segments,
    };
    assert_eq!(VIDEO_TIMEBASE_HZ, 90_000);
    assert_eq!(span(&[(1, 10), (2, 25)]), 15);
    let _fetch = fetch_segments;
    let _wait = wait_for_segments;
    let _pace = assert_paced_at_25fps;
    let _ceiling = crate::support::shared_it::OBSERVE_CEILING;
    let _fixture = crate::support::shared_it::fixture_string;
    let _exchange = crate::support::raw_http::exchange;
    let _observe = crate::support::shared_it::observe_extinf;
    let _poll = crate::support::shared_it::poll_until_extinf;
    let _poll_yield = crate::support::shared_it::poll_until_extinf_yield;
    let resp = crate::support::raw_http::Resp {
        status: 201,
        headers: Vec::new(),
        body: "ok".to_owned(),
    };
    assert_eq!((resp.status, resp.body.as_str()), (201, "ok"));
}

#[cfg(all(any(feature = "whip", feature = "whep"), test))]
#[test]
fn raw_http_client_helpers_are_reachable() {
    let _exchange = crate::support::raw_http::EXCHANGE_DEADLINE;
    let _http = crate::support::raw_http::http;
}

const WATCHDOG_PID_FILE: &str = "MX_WATCHDOG_PID_FILE";

#[test]
fn watchdog_child_starts_a_server_and_reports_its_pid() {
    let Ok(path) = std::env::var(WATCHDOG_PID_FILE) else {
        return;
    };
    if !crate::support::mediamtx::available() {
        return;
    }
    let server =
        crate::support::mediamtx::Mediamtx::start("watchdog-child", false, "  all_others:\n");
    std::fs::write(path, server.pid().to_string()).expect("write child server pid");
    loop {
        std::thread::park();
    }
}

#[test]
fn a_sigkilled_test_process_leaves_no_server() {
    if !crate::support::mediamtx::available() {
        eprintln!("SKIP a_sigkilled_test_process_leaves_no_server: mediamtx not on PATH");
        return;
    }
    let file = test_fixtures::process::scratch_file("watchdog-parent", "pid");
    let mut child = std::process::Command::new(std::env::current_exe().expect("test binary"))
        .args([
            "--exact",
            "harness_guard::watchdog_child_starts_a_server_and_reports_its_pid",
            "--nocapture",
        ])
        .env(WATCHDOG_PID_FILE, &*file)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn child test");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let pid = loop {
        if let Ok(text) = std::fs::read_to_string(&file)
            && let Ok(pid) = text.trim().parse::<u32>()
        {
            break pid;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "child never reported its server PID"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    let name = server_name(pid);
    assert_eq!(name, "mediamtx", "PID {pid} is not the mediamtx we started");
    let _ = child.kill();
    let _ = child.wait();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while process_alive(pid) {
        assert!(
            std::time::Instant::now() < deadline,
            "mediamtx {pid} leaked after SIGKILL"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

fn server_name(pid: u32) -> String {
    std::process::Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "comm="])
        .output()
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
        .unwrap_or_default()
}

#[test]
fn a_normally_dropped_mediamtx_is_gone() {
    if !crate::support::mediamtx::available() {
        eprintln!("SKIP a_normally_dropped_mediamtx_is_gone: mediamtx not on PATH");
        return;
    }
    let pid = {
        let server =
            crate::support::mediamtx::Mediamtx::start("normal-drop", false, "  all_others:\n");
        let pid = server.pid();
        assert_eq!(server_name(pid), "mediamtx", "PID {pid} is not mediamtx");
        pid
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while process_alive(pid) {
        assert!(
            std::time::Instant::now() < deadline,
            "mediamtx {pid} survived a normal drop"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_ne!(server_name(pid), "mediamtx", "PID {pid} was reused");
}
