//! `v2` never reads a clock and does no I/O: every instant is an argument
//! (`docs/rtsp-runtime/RTSP2-DESIGN.md` section 1).
//!
//! **Lexical, not a proof**: a renamed import evades it; review is the control.

use workspace_guards::scan::non_test_source;
use workspace_guards::src_files;

const NEEDLES: &[&str] = &[
    "SystemTime",
    "Instant::now",
    "Timestamp::now",
    "Zoned::now",
    "UNIX_EPOCH",
    "std::time::Instant",
    "Utc::now",
    "Local::now",
    "OffsetDateTime::now",
    "tokio::",
    "std::net",
    "std::io",
    "std::fs",
    "thread::",
];

fn v2_files() -> Vec<(String, String)> {
    let mut files = src_files("rtsp-runtime");
    files.retain(|(path, _)| path.contains("src/v2/"));
    files
}

#[test]
fn no_clock_read_and_no_io_in_v2() {
    let mut hits = Vec::new();
    for (path, source) in v2_files() {
        for (number, line) in non_test_source(&source).lines().enumerate() {
            let code = line.split("//").next().unwrap_or_default();
            let found = NEEDLES.iter().filter(|needle| code.contains(**needle));
            hits.extend(found.map(|needle| format!("{path}:{}: {needle}", number + 1)));
        }
    }
    assert!(hits.is_empty(), "{}", hits.join("\n"));
}

#[test]
fn the_scan_covers_the_client_engine() {
    let files = v2_files();
    for name in ["client/mod.rs", "client/session.rs", "client/connection.rs"] {
        assert!(
            files.iter().any(|(path, _)| path.ends_with(name)),
            "{name} is not scanned"
        );
    }
}
