//! End-to-end: the real `media-doctor watch` binary. Ports are kernel-assigned
//! (`:0`) and learnt from the binary's own start-up line — no reserve-then-
//! rebind, no readiness poll, no sleeps. The server's connection-policy
//! behaviours are tested in-process in `src/metrics_server.rs`.
//!
//! Disposition of the former tests in this file (audit MD-W9 era):
//!
//! | Old test | Disposition | New test |
//! |---|---|---|
//! | `idle_client_does_not_block_a_second_scraper` | re-expressed | `metrics_server::tests::idle_client_does_not_block_a_second_scraper` |
//! | `repeated_scrapes_all_succeed_with_a_stalled_client_outstanding` | re-expressed | `metrics_server::tests::repeated_scrapes_succeed_with_stalled_clients_outstanding` |
//! | `connections_beyond_the_cap_are_refused` | re-expressed (over-cap sockets are closed at accept; deterministic accept order, no probe loop, no sleeps) | `metrics_server::tests::connections_beyond_the_cap_are_closed_promptly_and_do_not_accumulate` |
//! | `connection_flood_beyond_the_cap_still_serves_after_it_drains` | re-expressed | `metrics_server::tests::flood_beyond_the_cap_drains_and_serving_resumes` |
//! | `dribbling_client_is_dropped_at_the_total_deadline` | re-expressed (not made moot by hyper: its header-read timeout needs a timer set) | `metrics_server::tests::dribbling_client_is_dropped_at_the_deadline` |
//! | `refusal_response_uses_crlf_framing` | retired: pinned hand-written `HTTP/1.1 503` bytes; hyper now writes every status line and header, and over-cap refusal is a prompt close | none |
//! | helpers `free_port`, readiness poll, `hold_connections`, `all_open`, `PROBE_PATIENCE` | retired: reserve-then-rebind port allocation and accept-order probing existed only because the old server could not report its bound address or admit deterministically; replaced by port-0 listeners | none |

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream, UdpSocket};
use std::process::{ChildStderr, Command, Stdio};
use std::time::{Duration, Instant};
use test_fixtures::process::KillOnDrop;

const TS_PACKET_SIZE: usize = 188;
const DATAGRAM_PACKETS: usize = 7;

/// The kernel's `SO_RCVBUF` grant for a freshly bound loopback UDP socket that
/// asked for `requested` bytes, so a test can decide whether `watch` should
/// warn without assuming this host's limits.
fn kernel_grant(requested: u32) -> usize {
    let want = std::num::NonZeroU32::new(requested).expect("non-zero request");
    let socket = media_doctor::udp::bind_udp(
        "127.0.0.1:0".parse().expect("address"),
        &media_doctor::udp::udp_options(Some(want), false, None),
    )
    .expect("bind a probe socket");
    media_doctor::udp::recv_buffer_size(&socket).expect("read back SO_RCVBUF")
}

/// Spawn `watch` on port 0 for both sockets, returning its live stderr reader
/// so a test can observe diagnostics emitted after start-up.
fn spawn_watch_stream(
    extra: &[&str],
) -> (KillOnDrop, SocketAddr, SocketAddr, BufReader<ChildStderr>) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_media-doctor"))
        .args([
            "watch",
            "--udp",
            "127.0.0.1:0",
            "--metrics-addr",
            "127.0.0.1:0",
        ])
        .args(extra)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn watch");
    let stderr = child.stderr.take().unwrap();
    let guard = KillOnDrop(child);
    let mut reader = BufReader::new(stderr);
    let mut warnings = Vec::new();
    loop {
        let mut line = String::new();
        let read = reader.read_line(&mut line).expect("start-up line");
        assert!(
            read > 0,
            "watch exited before its start-up line; warnings: {warnings:?}",
        );
        if !line.contains("ingesting UDP") {
            warnings.push(line.trim_end().to_owned());
            continue;
        }
        // "media-doctor watch: ingesting UDP 127.0.0.1:PORT, metrics on http://127.0.0.1:PORT/metrics"
        let udp = line
            .split("UDP ")
            .nth(1)
            .and_then(|s| s.split(',').next())
            .expect(&line)
            .parse()
            .expect(&line);
        let http = line
            .split("http://")
            .nth(1)
            .and_then(|s| s.split("/metrics").next())
            .expect(&line)
            .parse()
            .expect(&line);
        let _ = warnings;
        return (guard, udp, http, reader);
    }
}

/// Spawn `watch` on port 0 for both sockets and return the addresses it printed
/// together with any warning lines it emitted before its start-up line.
fn spawn_watch(extra: &[&str]) -> (KillOnDrop, SocketAddr, SocketAddr, Vec<String>) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_media-doctor"))
        .args([
            "watch",
            "--udp",
            "127.0.0.1:0",
            "--metrics-addr",
            "127.0.0.1:0",
        ])
        .args(extra)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn watch");
    let stderr = child.stderr.take().unwrap();
    let guard = KillOnDrop(child);
    let mut reader = BufReader::new(stderr);
    let mut warnings = Vec::new();
    loop {
        let mut line = String::new();
        let read = reader.read_line(&mut line).expect("start-up line");
        assert!(
            read > 0,
            "watch exited before its start-up line; warnings: {warnings:?}",
        );
        if !line.contains("ingesting UDP") {
            warnings.push(line.trim_end().to_owned());
            continue;
        }
        // "media-doctor watch: ingesting UDP 127.0.0.1:PORT, metrics on http://127.0.0.1:PORT/metrics"
        let udp = line
            .split("UDP ")
            .nth(1)
            .and_then(|s| s.split(',').next())
            .expect(&line)
            .parse()
            .expect(&line);
        let http = line
            .split("http://")
            .nth(1)
            .and_then(|s| s.split("/metrics").next())
            .expect(&line)
            .parse()
            .expect(&line);
        // Keep draining stderr after the start-up line: watch diagnostics
        // now go there, and closing the pipe would kill the child on its
        // first finding ("failed printing to stderr").
        std::thread::spawn(move || {
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap_or(0) > 0 {
                line.clear();
            }
        });
        return (guard, udp, http, warnings);
    }
}

fn scrape(addr: SocketAddr) -> String {
    let mut s = TcpStream::connect(addr).expect("connect");
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    s.write_all(b"GET /metrics HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .unwrap();
    let mut out = String::new();
    let _ = s.read_to_string(&mut out);
    out
}

fn metric(text: &str, name: &str) -> Option<f64> {
    text.lines()
        .find_map(|l| l.strip_prefix(name)?.strip_prefix(' ')?.trim().parse().ok())
}

#[test]
fn first_scrape_already_lists_every_family() {
    let (_g, _udp, http, _warnings) = spawn_watch(&[]);
    let body = scrape(http);
    assert!(body.starts_with("HTTP/1.1 200 OK"), "{body}");
    assert_eq!(
        metric(&body, "media_doctor_packets_total"),
        Some(0.0),
        "{body}"
    );
}

/// The last datagrams before the feed goes quiet must still be published
/// (the binary flushes when its socket read times out).
#[test]
fn final_datagrams_become_visible_after_the_feed_stops() {
    let (_g, udp, http, _warnings) = spawn_watch(&[]);
    let bytes = std::fs::read(test_fixtures::path("ts/m6-single.ts")).unwrap();
    let packets = bytes.len() / TS_PACKET_SIZE;
    let tx = UdpSocket::bind("127.0.0.1:0").unwrap();
    for chunk in bytes.chunks(DATAGRAM_PACKETS * TS_PACKET_SIZE) {
        tx.send_to(chunk, udp).unwrap();
    }
    // Condition-wait, bounded; each scrape is one real round trip.
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let body = scrape(http);
        // UDP on loopback can drop under load; require "most", and stability of the flush.
        if metric(&body, "media_doctor_packets_total").is_some_and(|n| n >= (packets as f64) * 0.5)
        {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "packets never became visible: {body}"
        );
    }
}

#[test]
fn bad_metrics_address_is_a_startup_error_not_a_hang() {
    let out = Command::new(env!("CARGO_BIN_EXE_media-doctor"))
        .args([
            "watch",
            "--udp",
            "127.0.0.1:0",
            "--metrics-addr",
            "not-an-address",
        ])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--metrics-addr"));
}

#[test]
fn udp_interface_flag_is_validated() {
    let out = Command::new(env!("CARGO_BIN_EXE_media-doctor"))
        .args([
            "watch",
            "--udp",
            "127.0.0.1:0",
            "--udp-interface",
            "300.1.1.1",
        ])
        .output()
        .unwrap();
    assert!(!out.status.success());
    // The message is ours (not clap's "unexpected argument"): it names the
    // flag AND says what was wrong with the value.
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("invalid --udp-interface") && stderr.contains("not an IPv4 address"),
        "{stderr}"
    );
}

const REQUEST: &[u8] = b"GET /metrics HTTP/1.1\r\nHost: localhost\r\n\r\n";

/// `--metrics-max-conns 0` would refuse every scrape while the endpoint runs,
/// so it must be rejected at parse time with the flag named (audit a20-56).
#[test]
fn zero_metrics_max_conns_is_rejected() {
    let out = test_fixtures::process::output_bounded(
        Command::new(env!("CARGO_BIN_EXE_media-doctor")).args([
            "watch",
            "--udp",
            "127.0.0.1:0",
            "--metrics-addr",
            "127.0.0.1:0",
            "--metrics-max-conns",
            "0",
        ]),
        Duration::from_secs(10),
    )
    .expect("a rejected flag must exit, not start the server");
    assert!(!out.status.success(), "0 connections must not be accepted");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("--metrics-max-conns"), "{stderr}");
}

/// A zero `--metrics-io-timeout-ms` would drop every connection the moment it
/// is accepted, so it must be rejected at parse time with the flag named
/// (audit a20-56).
#[test]
fn zero_metrics_io_timeout_is_rejected() {
    let out = test_fixtures::process::output_bounded(
        Command::new(env!("CARGO_BIN_EXE_media-doctor")).args([
            "watch",
            "--udp",
            "127.0.0.1:0",
            "--metrics-addr",
            "127.0.0.1:0",
            "--metrics-io-timeout-ms",
            "0",
        ]),
        Duration::from_secs(10),
    )
    .expect("a rejected flag must exit, not start the server");
    assert!(
        !out.status.success(),
        "a zero deadline must not be accepted"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("--metrics-io-timeout-ms"), "{stderr}");
}

/// `--metrics-max-conns` is the CAP and nothing else: with a cap of 1 and a
/// long deadline, a held first connection keeps its slot while the second is
/// closed at accept, and the first then still gets a full response. (Swapping
/// the two arguments gives a 1 ms deadline and a huge cap: the first
/// connection is dropped by the deadline, so the final request fails.)
#[test]
fn metrics_max_conns_flag_is_the_cap() {
    let (_g, _udp, http, _warnings) = spawn_watch(&[
        "--metrics-max-conns",
        "1",
        "--metrics-io-timeout-ms",
        "60000",
    ]);
    let mut first = TcpStream::connect(http).expect("first connect");
    let mut second = TcpStream::connect(http).expect("second connect");
    second
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let mut buf = [0u8; 16];
    // Over the cap: the server closes it (EOF or reset), never serves it.
    match second.read(&mut buf) {
        Ok(0) | Err(_) => {}
        Ok(n) => panic!("over-cap connection was served {n} bytes"),
    }
    // The held connection kept its slot and is still served.
    first
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    first.write_all(REQUEST).expect("first still open");
    let mut out = String::new();
    let _ = first.read_to_string(&mut out);
    assert!(out.starts_with("HTTP/1.1 200 OK"), "{out}");
}

/// `--metrics-io-timeout-ms` is the DEADLINE and nothing else: an idle
/// connection is dropped after about that long. Swapped arguments (8 ms) end
/// it far too early; ignoring the flag (default 5 s) far too late.
#[test]
fn metrics_io_timeout_flag_is_the_deadline() {
    const TIMEOUT_MS: u64 = 400;
    let (_g, _udp, http, _warnings) =
        spawn_watch(&["--metrics-max-conns", "8", "--metrics-io-timeout-ms", "400"]);
    // Warm up: the metrics thread's runtime starts after the start-up line, so
    // the first connection would otherwise include that start-up latency.
    assert!(scrape(http).starts_with("HTTP/1.1 200 OK"));
    let mut idle = TcpStream::connect(http).expect("connect");
    idle.set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let start = Instant::now();
    let mut buf = [0u8; 256];
    // Blocks until the server closes the idle connection.
    let _ = idle.read(&mut buf);
    let elapsed = start.elapsed();
    assert!(
        elapsed >= Duration::from_millis(TIMEOUT_MS / 2),
        "dropped far too early: {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_millis(TIMEOUT_MS * 5),
        "dropped far too late (flag ignored?): {elapsed:?}"
    );
}

/// A request the kernel cannot grant produces the "kernel granted less than
/// requested" warning. Host-dependent, so the expectation is derived from the
/// kernel's own grant to an identically configured probe socket.
#[test]
fn an_ungranted_so_rcvbuf_request_warns_before_the_start_up_line() {
    const REQUESTED: u32 = 2_147_483_647;
    let granted = kernel_grant(REQUESTED);
    let (_g, _udp, _http, warnings) = spawn_watch(&["--udp-rcvbuf", "2147483647"]);
    let text = warnings.join("\n");
    if granted < REQUESTED as usize {
        assert!(
            text.contains("SO_RCVBUF requested 2147483647 bytes"),
            "a short grant must warn; grant {granted}, warnings {text:?}",
        );
    } else {
        assert!(
            !text.contains("SO_RCVBUF requested"),
            "a fully granted request must not warn; warnings {text:?}",
        );
    }
}

/// A grant that meets the request is not a shortfall and must stay quiet.
#[test]
fn a_granted_so_rcvbuf_request_does_not_warn() {
    const REQUESTED: u32 = 4096;
    let granted = kernel_grant(REQUESTED);
    let (_g, _udp, _http, warnings) = spawn_watch(&["--udp-rcvbuf", "4096"]);
    let text = warnings.join("\n");
    if granted >= REQUESTED as usize {
        assert!(
            !text.contains("SO_RCVBUF requested"),
            "a granted request must not warn; warnings {text:?}",
        );
    } else {
        assert!(
            text.contains("SO_RCVBUF requested 4096 bytes"),
            "a short grant must warn; grant {granted}, warnings {text:?}",
        );
    }
}

/// Cross-reload HLS pacing and finding visibility when the feed is silent.
/// The library takes its interval from the caller; no datagram is fed here,
/// so only the read-timeout path of `ingest_loop` can drive these reloads.
#[cfg(feature = "metrics")]
#[test]
fn silent_feed_reloads_on_the_callers_clock_and_exposes_report_findings() {
    use std::time::Duration as StdDuration;
    const INTERVAL: StdDuration = StdDuration::from_secs(2);

    let _scratch = test_fixtures::scratch::scratch_dir("watch-silent-reload");
    let base = concat!(
        "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:8\n",
        "#EXT-X-MEDIA-SEQUENCE:0\n",
        "#EXTINF:8,\nseg0.ts\n#EXTINF:8,\nseg1.ts\n"
    );
    let changed = base.replace("#EXT-X-TARGETDURATION:8", "#EXT-X-TARGETDURATION:9");

    let limits = media_doctor::WatchLimits::for_profile(broadcast_core::Profile::Embedded)
        .with_hls_reload_interval(INTERVAL)
        .with_report_cap(8);
    let mut state = media_doctor::WatchState::new(limits);
    let parse_limits =
        broadcast_hls::limits::Limits::for_profile(broadcast_core::Profile::Embedded);

    let mut clock = StdDuration::ZERO;
    let mut reads = 0u64;
    // Only clock ticks: no `feed_datagram` call at all.
    for tick in 0..=10u32 {
        let text = if tick >= 5 { changed.as_str() } else { base };
        let playlist =
            broadcast_hls::MediaPlaylist::parse(text, &parse_limits).expect("parse playlist");
        if state.hls_reload_due(clock) {
            let _ = state.observe_hls_reload_at(&playlist, clock);
            reads += 1;
        }
        clock += StdDuration::from_secs(1);
    }
    assert_eq!(reads, 6, "clock 0/2/4/6/8/10 must each reload once");
    let snapshot = state.snapshot();
    assert_eq!(snapshot.datagrams, 0);
    assert_eq!(snapshot.hls_reload_reloads, reads);
    assert!(!state.report().is_empty(), "findings must be in the Report");
    assert!(
        state
            .report()
            .findings()
            .iter()
            .any(|f| f.rule_id == "hls-reload-target-duration")
    );
    let body = media_doctor::render_metrics(&state);
    assert!(
        body.contains(
            "media_doctor_hls_reload_findings_total{rule_id=\"hls-reload-target-duration\"}"
        ),
        "per-rule counters must be in the exposition: {body}"
    );
    assert!(
        !body.contains("media_doctor_hls_reload_finding{"),
        "per-finding gauge family must be gone: {body}"
    );
}

/// The binary must reload and publish findings even with no datagrams sent:
/// its socket read timeout is the clock tick that drives the reload arm.
#[cfg(feature = "metrics")]
#[test]
fn watch_exposes_report_findings_without_datagrams() {
    let scratch = test_fixtures::scratch::scratch_dir("watch-no-datagram-findings");
    let path = scratch.path().join("playlist.m3u8");
    let base = concat!(
        "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:8\n",
        "#EXT-X-MEDIA-SEQUENCE:0\n",
        "#EXTINF:8,\nseg0.ts\n#EXTINF:8,\nseg1.ts\n"
    );
    std::fs::write(&path, base).unwrap();
    let args = [
        "--hls-reload".to_string(),
        path.to_string_lossy().into_owned(),
        "--hls-reload-interval-ms".to_string(),
        "100".to_string(),
    ];
    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let (_guard, _udp, http, _warnings) = spawn_watch(&arg_refs);

    // Let the first reload establish the baseline before editing: a change
    // on the very first read is not a cross-reload change.
    let baseline_deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let body = scrape(http);
        if metric(&body, "media_doctor_hls_reload_total").is_some_and(|n| n >= 2.0) {
            break;
        }
        assert!(
            Instant::now() < baseline_deadline,
            "watch never reloaded the playlist: {body}"
        );
    }
    std::fs::write(
        &path,
        base.replace("#EXT-X-TARGETDURATION:8", "#EXT-X-TARGETDURATION:9"),
    )
    .unwrap();

    // A later reload sees an edited target duration => a finding.
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        std::thread::sleep(Duration::from_millis(50));
        let body = scrape(http);
        if body.contains(
            "media_doctor_hls_reload_findings_total{rule_id=\"hls-reload-target-duration\"}",
        ) {
            assert!(
                !body.contains("media_doctor_hls_reload_finding{"),
                "per-finding gauge family must be gone: {body}"
            );
            return;
        }
        assert!(
            Instant::now() < deadline,
            "findings never became visible without datagrams: {body}"
        );
    }
}

/// The real watch binary must surface cross-reload findings on stderr, with
/// the rule id, message and (for segment findings) the HLS MSN.
#[cfg(feature = "metrics")]
#[test]
fn watch_prints_reload_findings_with_rule_message_and_msn() {
    use std::sync::mpsc;

    let scratch = test_fixtures::scratch::scratch_dir("watch-reload-finding-stderr");
    let path = scratch.path().join("playlist.m3u8");
    let base = concat!(
        "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:8\n",
        "#EXT-X-MEDIA-SEQUENCE:0\n",
        "#EXTINF:8,\nseg0.ts\n#EXTINF:8,\nseg1.ts\n"
    );
    std::fs::write(&path, base).unwrap();
    let p = path.to_string_lossy().into_owned();
    let (_guard, _udp, http, stderr) =
        spawn_watch_stream(&["--hls-reload", &p, "--hls-reload-interval-ms", "100"]);

    // Read post-start-up diagnostics on a bounded channel so a missing line
    // fails the test instead of hanging it.
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in stderr.lines() {
            if tx.send(line.expect("stderr line")).is_err() {
                break;
            }
        }
    });

    // Establish the baseline before editing: the first read cannot produce a
    // cross-reload finding.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let body = scrape(http);
        if metric(&body, "media_doctor_hls_reload_total").is_some_and(|n| n >= 2.0) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "watch never reloaded the playlist: {body}"
        );
        std::thread::sleep(Duration::from_millis(25));
    }

    std::fs::write(&path, base.replace("seg0.ts", "seg0-changed.ts")).unwrap();

    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let line = match rx.recv_timeout(remaining) {
            Ok(line) => line,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                panic!("no reload finding reached stderr before the deadline")
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                panic!("watch stderr closed before a reload finding")
            }
        };
        if line.contains("hls-reload-segment-immutable") {
            assert!(
                line.contains(
                    "A Media Segment kept its Media Sequence Number but changed its URI, duration or discontinuity flag"
                ),
                "finding message missing: {line}"
            );
            assert!(line.contains("msn=0"), "HLS MSN missing: {line}");
            return;
        }
    }
}
