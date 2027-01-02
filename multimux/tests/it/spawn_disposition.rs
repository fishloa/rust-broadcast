//! SP1.4 spawn-disposition guard (W2b-1 Task 7).
//!
//! Every non-test `tokio::spawn` / `spawn_blocking` / `thread::spawn` / `…
//! .spawn(` in `src/**` must appear in the [`DISPOSITION`] table, keyed by file,
//! enclosing `fn` and the spawn's ordinal within that fn (so a refactor that
//! only moves lines never breaks it), with its owner and cancellation path. A NEW untracked spawn fails this test,
//! so "every spawn has a disposition" cannot silently rot.
//!
//! The scanner strips `#[cfg(test)] mod` bodies using the same whole-file
//! string/raw-string/comment-aware brace walker as `no_handroll_guard.rs`, so
//! a spawn inside a test module is not counted and a raw string cannot desync
//! the walker.
//!
//! **This is a lexical tripwire, not a proof.** Code review is the real control.

use std::fs;
use std::path::Path;

/// `(file suffix, enclosing fn name, 1-based ordinal of the spawn among the
/// spawns inside that fn in that file, owner + cancellation-path reason)`.
const DISPOSITION: &[(&str, &str, u32, &str)] = &[
    (
        "prometheus.rs",
        "spawn_upkeep_with",
        1,
        "the process-wide metrics upkeep task; ends with the Tokio runtime that installed the recorder",
    ),
    (
        "source/sdp.rs",
        "load_sdp",
        1,
        "spawn_blocking bounded SDP file read; awaited inline (owned by the caller)",
    ),
    (
        "source/file_reader.rs",
        "spawn",
        1,
        "FileReader::spawn -> SpawnedReader (owns a CancellationToken; Drop cancels)",
    ),
    (
        "route/mod.rs",
        "poll_dvr",
        1,
        "spawn_blocking DVR persist; awaited inline",
    ),
    (
        "route/mod.rs",
        "finish_dvr",
        1,
        "spawn_blocking final DVR flush and archive retirement of a removed or shut-down route; awaited inline by remove_route and the shutdown paths",
    ),
    (
        "route/mod.rs",
        "settle_archive_predecessors",
        1,
        "spawn_blocking final archive flush and recorder release of programs gone after a replace; bounded (two polls per program), detached by the ingest loop, the handle returned to tests",
    ),
    (
        "route/mod.rs",
        "release_retained_in_time",
        1,
        "timer that frees the replaced programs a program retains; owned by that program (AbortOnDropHandle), aborted when it is replaced or dropped, holds it weakly",
    ),
    (
        "route/mod.rs",
        "continue_from",
        1,
        "one-shot timer that lets go of a replaced route's media; ends after one retention period, holds the route's map weakly",
    ),
    (
        "http.rs",
        "ensure_warm",
        1,
        "spawn_blocking egress warm-up (ServedEgress::prepare) under a WARMS permit; awaited inline (owned by the request)",
    ),
    (
        "dvr.rs",
        "floor_from_scan",
        1,
        "spawn_blocking DVR write; awaited inline",
    ),
    (
        "testutil.rs",
        "forward",
        1,
        "the loopback gzip proxy of a pull test; the test aborts the returned handle",
    ),
    (
        "source/client_host.rs",
        "perform",
        1,
        "one HTTP request task per Action::HttpRequest of the session; owned by SessionStep, which aborts it on Action::Close and aborts every outstanding one on drop",
    ),
    (
        "source/client_host.rs",
        "perform",
        2,
        "one TCP read task per Action::TcpConnect of the session; owned by SessionStep, which aborts it on Action::Close and aborts every outstanding one on drop",
    ),
    (
        "source/client_host.rs",
        "register_socket",
        1,
        "one datagram receive task per Action::UdpBind of the session; owned by SessionStep, which aborts it on Action::Close and aborts every outstanding one on drop",
    ),
    (
        "push/rtsp.rs",
        "close",
        1,
        "RTSP push `close` best-effort TEARDOWN: spawned on the current runtime handle (`Handle::try_current`, skipped outside one), the JoinHandle is stored on the transport and an already-running one is aborted on a superseding close, bounded by TEARDOWN_TIMEOUT",
    ),
    (
        "source/rtmp.rs",
        "ensure_infra",
        1,
        "RTMP accept pump TaskTracker",
    ),
    (
        "source/rtmp.rs",
        "serve_for_test_with_read_load",
        1,
        "RTMP run task; owned by the route supervisor handle",
    ),
    (
        "source/rtmp.rs",
        "serve_for_test_with_read_load",
        2,
        "RTMP accept pump; owned by the route supervisor handle",
    ),
    (
        "source/rtmp.rs",
        "run_rtmp_with_clock",
        1,
        "one read task per admitted RTMP session, on the run loop's JoinSet (dropped with run_rtmp, which aborts every reader); each ends itself on a terminal read or when the outcome channel closes",
    ),
    (
        "source/whip.rs",
        "ensure_infra",
        1,
        "WHIP signalling server TaskTracker (WhipInfra)",
    ),
    (
        "source/whip.rs",
        "serve_read_load_inner",
        1,
        "WHIP run task; owned by the route supervisor handle",
    ),
    (
        "source/whip.rs",
        "serve_read_load_inner",
        2,
        "WHIP accept pump; owned by the route supervisor handle",
    ),
    (
        "source/whip.rs",
        "run_whip_with_clock",
        1,
        "one read task per admitted WHIP session, on the run loop's JoinSet (dropped with run_whip, which aborts every reader) with its AbortHandle aborted when the publisher reaps the session; ends itself on a terminal read or when the outcome channel closes",
    ),
    (
        "push/cmaf.rs",
        "drive_cmaf_push",
        1,
        "one upload per CMAF track in flight, on drive_cmaf_push's JoinSet (dropped, and every upload aborted, when the push ends)",
    ),
    (
        "source/dashif_ingest.rs",
        "run_dashif_ingest",
        1,
        "DASH-IF ingest pump task; owned by run_dashif_ingest (aborted on serve exit)",
    ),
    (
        "source/dashif_ingest.rs",
        "drop",
        1,
        "one send of an upload's Abort when the job queue was full; ends when the pump takes the job or its channel closes (the pump is aborted on serve exit)",
    ),
    (
        "output/whep.rs",
        "serve_whep_for_test_saturated_accept",
        1,
        "WHEP saturated-accept test harness server; cancelled by the returned token",
    ),
    (
        "output/whep.rs",
        "serve_whep_run_for_test",
        1,
        "serve_whep_run_for_test -> run_whep_with_tracker; cancelled by the returned token",
    ),
    (
        "output/whep.rs",
        "serve_whep_run_probed_with_sockets_for_test",
        1,
        "serve_whep_run_probed_with_sockets_for_test -> run_whep_on_probed_with_limits; cancelled by the returned WhepRunHarness token (test-hooks only)",
    ),
    (
        "output/whep.rs",
        "run_whep_on_probed_with_limits",
        1,
        "WHEP signalling server; JOINED before run_whep returns (port-release ordering)",
    ),
    (
        "output/whep.rs",
        "run_whep_on_probed_with_limits",
        2,
        "WHEP viewer session on the run's session TaskTracker (close()+wait() on cancel)",
    ),
    (
        "output/whep_socket.rs",
        "bind",
        1,
        "the shared media socket's receive loop; owned by its SharedSocket, whose Drop aborts it when the route's state (and every attached viewer) is gone",
    ),
    (
        "origin/mod.rs",
        "serve_impl_with_task_gauge",
        1,
        "per-connection task on the listener's TaskTracker (serve_hyper_util reaps finished tasks)",
    ),
    (
        "origin/write_stall.rs",
        "new@2",
        1,
        "write-stall watchdog of one HTTP/2 response; ends when the body and its pieces are dropped (the connection closing drops them), or on its idle timer",
    ),
    (
        "output/smooth.rs",
        "prepare",
        1,
        "spawn_blocking for a Smooth plan or fragment build, bounded by the program's MAX_CONCURRENT_BUILDS semaphore (permit moved into the closure); awaited inline (owned by the request)",
    ),
    (
        "output/catchup.rs",
        "run_scan_on",
        1,
        "spawn_blocking catch-up scan under an owned scan permit; awaited inline, and the permit rides the blocking task",
    ),
    (
        "origin/mod.rs",
        "serve_with_registry_impl",
        1,
        "Ctrl-C/SIGTERM shutdown watcher; aborted/awaited at process shutdown",
    ),
    (
        "origin/mod.rs",
        "spawn_following",
        1,
        "spawn_following -> follow_trunk; the returned JoinHandle is owned by the caller and dropped on route teardown (async drop cancels)",
    ),
    (
        "origin/mod.rs",
        "spawn_supervised_with",
        1,
        "supervise_driver; spawned under the route cancellation token",
    ),
    (
        "origin/admin.rs",
        "serve_with_admin",
        1,
        "external shutdown-signal watcher; aborted by hand at admin teardown",
    ),
    (
        "origin/admin.rs",
        "watch_external_shutdown",
        1,
        "shutdown-watch task translating the signal channel into the token; aborted by hand at admin teardown",
    ),
    (
        "origin/admin.rs",
        "serve_with_admin",
        2,
        "admin listener server task; joined/aborted at admin teardown",
    ),
    (
        "source/smooth_pull_golden.rs",
        "serve_fixture",
        1,
        "test server task; aborted at test end",
    ),
    (
        "source/smooth_pull_outage.rs",
        "a_smooth_route_plays_again_after_an_outage_longer_than_the_window",
        1,
        "test server task; aborted at test end",
    ),
    (
        "source/smooth_pull_outage.rs",
        "a_smooth_route_plays_again_after_an_outage_longer_than_the_window",
        2,
        "test pull task; cancelled and awaited at test end",
    ),
    (
        "source/dash_pull/tests.rs",
        "start_on",
        1,
        "test pull task; cancelled and aborted by the harness",
    ),
    (
        "source/dash_pull/tests.rs",
        "start_on",
        2,
        "test collector task; stopped by the harness",
    ),
    (
        "source/dash_pull/tests.rs",
        "serve_files_throttling",
        1,
        "test server task; aborted at test end",
    ),
    (
        "source/dash_pull/tests.rs",
        "serve_ranged_without_content_range",
        1,
        "test server task; aborted at test end",
    ),
    (
        "source/dash_pull/tests.rs",
        "handler",
        1,
        "test HTTP server task; aborted at test end",
    ),
    (
        "source/dash_pull/tests.rs",
        "mpd_here_media_there",
        1,
        "test HTTP server task; aborted at test end",
    ),
    (
        "source/dash_pull/tests.rs",
        "serve_live",
        1,
        "test HTTP server task; aborted at test end",
    ),
];

fn rs_files(dir: &Path, out: &mut Vec<(String, String)>) {
    for entry in fs::read_dir(dir).expect("read src dir") {
        let path = entry.expect("dir entry").path();
        if path.is_dir() {
            rs_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs")
            && !path.to_string_lossy().contains("/seam_tests/")
            && !path.to_string_lossy().ends_with("/test_support.rs")
            && !path.to_string_lossy().ends_with("/operator_recording.rs")
        {
            out.push((
                path.display().to_string(),
                fs::read_to_string(&path).expect("read source"),
            ));
        }
    }
}

/// The surviving (non-test-module) lines of `src` WITH their 1-based original
/// line numbers, so a hit reports the real line. Mirrors
/// `no_handroll_guard.rs`'s walker (string / raw-string / char / comment aware
/// across lines).
fn surviving_lines(src: &str) -> Vec<(usize, String)> {
    let b = src.as_bytes();
    let n = b.len();

    // Mark every byte inside a `#[cfg(test)] mod` span as removed.
    let mut removed = vec![false; n];
    let mut i = 0usize;
    while i < n {
        if let Some(span) = match_cfg_test_mod(b, i) {
            let end = match span.body_open {
                None => find_semicolon(b, span.mod_kw).unwrap_or(span.mod_kw),
                Some(open) => match_close_brace(b, open).unwrap_or(n - 1),
            };
            for r in removed.iter_mut().take(end + 1).skip(span.attr_start) {
                *r = true;
            }
            i = end + 1;
            continue;
        }
        i += 1;
    }

    // Emit each original line whose FIRST byte survived.
    let mut out = Vec::new();
    let mut line_start = 0usize;
    let mut original_line = 1usize;
    for (idx, &byte) in b.iter().enumerate() {
        let is_break = byte == b'\n';
        if is_break || idx == n - 1 {
            let end = if is_break { idx } else { n };
            if line_start < n && !removed[line_start] {
                out.push((
                    original_line,
                    String::from_utf8_lossy(&b[line_start..end]).into_owned(),
                ));
            }
            original_line += 1;
            line_start = idx + 1;
        }
    }
    out
}

/// Where a `#[cfg(test)] mod` starts: the attribute, the `mod` keyword and
/// the opening brace of its body (`None` for a `mod x;` declaration).
struct CfgTestMod {
    attr_start: usize,
    mod_kw: usize,
    body_open: Option<usize>,
}

fn match_cfg_test_mod(b: &[u8], from: usize) -> Option<CfgTestMod> {
    let n = b.len();
    let mut j = from;
    while j < n && (b[j] == b' ' || b[j] == b'\t') {
        j += 1;
    }
    let attr_end = if b[j..].starts_with(b"#[cfg(test)]") {
        j + 12
    } else if b[j..].starts_with(b"#[cfg(all(test,") {
        matching_bracket(b, j + 1)? + 1
    } else {
        return None;
    };
    let attr_start = j;
    let mut k = attr_end;
    loop {
        while k < n && matches!(b[k], b' ' | b'\t' | b'\r' | b'\n') {
            k += 1;
        }
        if k < n && b[k] == b'#' && k + 1 < n && b[k + 1] == b'[' {
            let close = matching_bracket(b, k + 1)?;
            k = close + 1;
            continue;
        }
        break;
    }
    if k + 3 <= n && &b[k..k + 3] == b"pub" {
        k += 3;
        if k < n && b[k] == b'(' {
            while k < n && b[k] != b')' {
                k += 1;
            }
            k += 1;
        }
        while k < n && matches!(b[k], b' ' | b'\t') {
            k += 1;
        }
    }
    if k + 4 > n || &b[k..k + 4] != b"mod " {
        return None;
    }
    let mod_kw = k;
    let mut m = k + 4;
    while m < n && (b[m] == b'_' || (b[m] as char).is_alphanumeric()) {
        m += 1;
    }
    while m < n && b[m] != b'{' && b[m] != b';' {
        m += 1;
    }
    if m >= n {
        return None;
    }
    if b[m] == b';' {
        return Some(CfgTestMod {
            attr_start,
            mod_kw,
            body_open: None,
        });
    }
    Some(CfgTestMod {
        attr_start,
        mod_kw,
        body_open: Some(m),
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ScanState {
    Normal,
    BlockComment(u32),
}

fn matching_bracket(b: &[u8], open: usize) -> Option<usize> {
    let mut depth = 0i32;
    let mut i = open;
    let mut state = ScanState::Normal;
    while i < b.len() {
        let (ns, consumed) = advance_state(b, i, &mut state);
        if state == ScanState::Normal {
            match b[i] {
                b'[' => depth += 1,
                b']' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(i);
                    }
                }
                _ => {}
            }
        }
        state = ns;
        i += 1 + consumed;
    }
    None
}

fn match_close_brace(b: &[u8], open: usize) -> Option<usize> {
    let mut depth = 0i32;
    let mut i = open;
    let mut state = ScanState::Normal;
    let mut seen_open = false;
    while i < b.len() {
        let (ns, consumed) = advance_state(b, i, &mut state);
        if state == ScanState::Normal {
            match b[i] {
                b'{' => {
                    depth += 1;
                    seen_open = true;
                }
                b'}' => {
                    depth -= 1;
                    if seen_open && depth == 0 {
                        return Some(i);
                    }
                }
                _ => {}
            }
        }
        state = ns;
        i += 1 + consumed;
    }
    None
}

fn advance_state(b: &[u8], i: usize, state: &mut ScanState) -> (ScanState, usize) {
    if let ScanState::BlockComment(depth) = *state {
        if i + 1 < b.len() && b[i] == b'*' && b[i + 1] == b'/' {
            return (
                if depth <= 1 {
                    ScanState::Normal
                } else {
                    ScanState::BlockComment(depth - 1)
                },
                1,
            );
        }
        if i + 1 < b.len() && b[i] == b'/' && b[i + 1] == b'*' {
            return (ScanState::BlockComment(depth + 1), 1);
        }
        return (ScanState::BlockComment(depth), 0);
    }
    if i + 1 < b.len() && b[i] == b'/' && b[i + 1] == b'/' {
        let mut k = i;
        while k < b.len() && b[k] != b'\n' {
            k += 1;
        }
        return (ScanState::Normal, k.saturating_sub(i).saturating_sub(1));
    }
    if i + 1 < b.len() && b[i] == b'/' && b[i + 1] == b'*' {
        return (ScanState::BlockComment(1), 1);
    }
    if let Some(end) = raw_string_span(b, i) {
        return (ScanState::Normal, end.saturating_sub(i));
    }
    if b[i] == b'"' {
        let mut k = i + 1;
        while k < b.len() {
            if b[k] == b'\\' {
                k += 2;
                continue;
            }
            if b[k] == b'"' {
                break;
            }
            k += 1;
        }
        return (ScanState::Normal, k.saturating_sub(i));
    }
    if b[i] == b'\'' {
        let mut k = i + 1;
        if k < b.len() && b[k] == b'\\' {
            k += 1;
        }
        if k < b.len() {
            k += 1;
        }
        if k < b.len() && b[k] == b'\'' {
            return (ScanState::Normal, k - i);
        }
    }
    (ScanState::Normal, 0)
}

fn raw_string_span(b: &[u8], i: usize) -> Option<usize> {
    let mut k = i;
    if k < b.len() && b[k] == b'b' {
        k += 1;
    }
    if k >= b.len() || b[k] != b'r' {
        return None;
    }
    k += 1;
    let hash_start = k;
    while k < b.len() && b[k] == b'#' {
        k += 1;
    }
    let hashes = k - hash_start;
    if k >= b.len() || b[k] != b'"' {
        return None;
    }
    k += 1;
    while k < b.len() {
        if b[k] == b'"' {
            let mut h = 0;
            while h < hashes && k + 1 + h < b.len() && b[k + 1 + h] == b'#' {
                h += 1;
            }
            if h == hashes {
                return Some(k + hashes);
            }
        }
        k += 1;
    }
    Some(b.len().saturating_sub(1))
}

fn find_semicolon(b: &[u8], from: usize) -> Option<usize> {
    let mut i = from;
    while i < b.len() {
        if b[i] == b';' {
            return Some(i);
        }
        i += 1;
    }
    None
}

const SPAWN_NEEDLES: &[&str] = &[
    "tokio::spawn(",
    "task::spawn(",
    "spawn_blocking(",
    "spawn_local(",
    "thread::spawn(",
    // A JoinSet/TaskTracker `.spawn(` (an owned-group spawn).
    ".spawn(",
];

/// `line` without a trailing `//` comment (a `//` inside a string literal stays).
fn code_part(line: &str) -> &str {
    let mut in_string = false;
    let mut previous = '\0';
    for (at, c) in line.char_indices() {
        match c {
            '"' if previous != '\\' => in_string = !in_string,
            '/' if !in_string && previous == '/' => return &line[..at - 1],
            _ => {}
        }
        previous = c;
    }
    line
}

/// The name a line declares with `fn`, if any.
fn declared_fn(text: &str) -> Option<&str> {
    let mut rest = text;
    while let Some(at) = rest.find("fn ") {
        let before_ok = rest[..at]
            .chars()
            .next_back()
            .is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
        let after = &rest[at + 3..];
        let name_len = after
            .find(|c: char| !(c.is_alphanumeric() || c == '_'))
            .unwrap_or(after.len());
        if before_ok && name_len > 0 {
            return Some(&after[..name_len]);
        }
        rest = after;
    }
    None
}

/// Every spawn site as `(file, enclosing fn, ordinal within that fn, line)`.
/// A spawn before any `fn` is attributed to `<top>`.
fn spawn_sites(files: &[(String, String)]) -> Vec<(String, String, u32, usize)> {
    let mut found = Vec::new();
    for (path, src) in files {
        let mut current = "<top>".to_string();
        let mut ordinal = 0u32;
        let mut declarations: std::collections::HashMap<String, usize> = Default::default();
        for (line_no, text) in surviving_lines(src) {
            if text.trim_start().starts_with("//") {
                continue;
            }
            if let Some(name) = declared_fn(code_part(&text)) {
                let seen = declarations.entry(name.to_string()).or_insert(0);
                *seen += 1;
                current = if *seen == 1 {
                    name.to_string()
                } else {
                    format!("{name}@{seen}")
                };
                ordinal = 0;
            }
            if SPAWN_NEEDLES.iter().any(|needle| text.contains(needle)) {
                ordinal += 1;
                found.push((path.clone(), current.clone(), ordinal, line_no));
            }
        }
    }
    found
}

/// Untracked sites and stale table entries for `found` against `table`.
fn problems(
    found: &[(String, String, u32, usize)],
    table: &[(&str, &str, u32, &str)],
) -> (Vec<String>, Vec<String>) {
    let matches = |path: &str, name: &str, ord: u32, entry: &(&str, &str, u32, &str)| {
        Path::new(path).ends_with(entry.0) && entry.1 == name && entry.2 == ord
    };
    let untracked = found
        .iter()
        .filter(|(path, name, ord, _)| !table.iter().any(|e| matches(path, name, *ord, e)))
        .map(|(path, name, ord, line)| format!("{path}:{line} (fn {name}, spawn #{ord})"))
        .collect();
    let stale = table
        .iter()
        .filter(|e| {
            !found
                .iter()
                .any(|(path, name, ord, _)| matches(path, name, *ord, e))
        })
        .map(|(f, name, ord, _)| format!("{f}: fn {name}, spawn #{ord}"))
        .collect();
    (untracked, stale)
}

#[test]
fn every_non_test_spawn_has_a_pinned_disposition() {
    let mut files = Vec::new();
    rs_files(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut files,
    );
    let found = spawn_sites(&files);
    let (untracked, stale) = problems(&found, DISPOSITION);
    assert!(
        untracked.is_empty(),
        "untracked spawn sites (add a DISPOSITION entry with owner + cancel path):\n{}",
        untracked.join("\n")
    );
    assert!(
        stale.is_empty(),
        "DISPOSITION entries no longer match a real spawn (update the table):\n{}",
        stale.join("\n")
    );
}

/// The guard bites: an unlisted spawn is reported, a listed one that moved to
/// other lines still matches, and one that disappeared is reported stale.
#[test]
fn the_guard_is_stable_under_line_moves_and_bites_on_new_and_gone_spawns() {
    let file = |body: &str| vec![("src/a.rs".to_string(), body.to_string())];
    let table: &[(&str, &str, u32, &str)] = &[("a.rs", "run", 1, "owner")];
    let base = "fn run() {\n    tokio::spawn(async {});\n}\n";

    let (untracked, stale) = problems(&spawn_sites(&file(base)), table);
    assert!(untracked.is_empty() && stale.is_empty());

    let shifted = format!("\n\n\n// moved\n{base}");
    let (untracked, stale) = problems(&spawn_sites(&file(&shifted)), table);
    assert!(
        untracked.is_empty() && stale.is_empty(),
        "blank lines must not matter"
    );

    let extra = "fn run() {\n    tokio::spawn(async {});\n    tokio::spawn(async {});\n}\n";
    let (untracked, _) = problems(&spawn_sites(&file(extra)), table);
    assert_eq!(untracked.len(), 1, "a second spawn in the fn is unlisted");

    let other = format!("{base}fn other() {{\n    tokio::spawn(async {{}});\n}}\n");
    let (untracked, _) = problems(&spawn_sites(&file(&other)), table);
    assert_eq!(untracked.len(), 1, "a spawn in a new fn is unlisted");

    let (_, stale) = problems(&spawn_sites(&file("fn run() {}\n")), table);
    assert_eq!(stale.len(), 1, "a listed spawn that is gone is stale");
}

#[test]
fn same_named_fns_are_told_apart_and_task_spawns_are_sites() {
    let file = |body: &str| vec![("src/a.rs".to_string(), body.to_string())];
    let table: &[(&str, &str, u32, &str)] = &[("a.rs", "run", 1, "owner")];
    let two = "impl A {\n fn run() {\n  tokio::spawn(async {});\n }\n}\nimpl B {\n fn run() {\n  tokio::spawn(async {});\n }\n}\n";
    let (untracked, _) = problems(&spawn_sites(&file(two)), table);
    assert_eq!(untracked.len(), 1, "B::run's spawn must be untracked");
    assert!(untracked[0].contains("run@2"), "{untracked:?}");
    let both: &[(&str, &str, u32, &str)] = &[("a.rs", "run", 1, "A"), ("a.rs", "run@2", 1, "B")];
    let (untracked, stale) = problems(&spawn_sites(&file(two)), both);
    assert!(untracked.is_empty() && stale.is_empty());
    let decoy = "fn real() {\n let x = 1; // see fn decoy\n tokio::spawn(async {});\n}\n";
    let (untracked, stale) = problems(&spawn_sites(&file(decoy)), &[("a.rs", "real", 1, "owner")]);
    assert!(
        untracked.is_empty() && stale.is_empty(),
        "a comment naming a fn is not a declaration"
    );
    let task = "fn run() {\n tokio::task::spawn(async {});\n}\n";
    assert_eq!(
        spawn_sites(&file(task)).len(),
        1,
        "tokio::task::spawn must be a site"
    );
    let local = "fn run() {\n tokio::task::spawn_local(async {});\n}\n";
    assert_eq!(
        spawn_sites(&file(local)).len(),
        1,
        "spawn_local must be a site"
    );
}
