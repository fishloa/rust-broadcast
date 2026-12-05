//! Test value constructors live in `test-harness::values` only.
//!
//! Copies of `nz` and `timescale` used to be redefined in test modules,
//! examples and fuzz targets across the workspace, so a fix to one copy did
//! not reach the others. The shared constructors are `nz`, `nz32` and
//! `timescale` in `test-harness::values`.
//!
//! The scan covers source, tests, examples and fuzz targets. Accessors named
//! `timescale` take `self` and are a different job. The one reviewed allowlist
//! entry is a helper whose signature is not the shared constructor.
//!
//! **This is a lexical tripwire, not a proof.** A renamed helper can evade it;
//! code review is the real control. Every allowlist entry is `(crate-relative
//! path, exact trimmed line, reason)` and a stale entry fails.

use std::fs;
use std::path::{Path, PathBuf};

use workspace_guards::workspace_root;

pub struct Entry {
    pub path: &'static str,
    pub line: &'static str,
    pub reason: &'static str,
}

pub const ALLOW: &[Entry] = &[
    Entry {
        path: "isobmff/src/emsg.rs",
        line: "fn timescale(value: u32) -> Option<Timescale> {",
        reason: "an optional-timescale helper for the emsg tests, not the infallible shared constructor",
    },
    Entry {
        path: "media-plane/src/ts_session.rs",
        line: "fn nz(n: usize) -> NonZeroUsize {",
        reason: "the `test-support` feature is a public API for host crates, which cannot depend on dev-only test-harness",
    },
    Entry {
        path: "media-plane/src/ts_session.rs",
        line: "pub fn timescale(value: u32) -> Timescale {",
        reason: "the `test-support` feature is a public API for host crates, which cannot depend on dev-only test-harness",
    },
];

const SKIP_DIRS: &[&str] = &[
    "target",
    ".git",
    "node_modules",
    "private",
    "third_party",
    "test-harness",
    "workspace-guards",
    "tombstones",
];

pub fn scan(root: &Path) -> Vec<String> {
    let mut files = Vec::new();
    walk(root, &mut files);
    let mut bad = Vec::new();
    for path in files {
        let rel = path
            .strip_prefix(root)
            .expect("under root")
            .to_string_lossy()
            .replace('\\', "/");
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        for line in text.lines() {
            let trimmed = line.trim();
            let is_helper = trimmed.contains("fn nz(") || trimmed.contains("fn timescale(");
            if !is_helper || trimmed.contains("self") {
                continue;
            }
            if ALLOW
                .iter()
                .any(|e| e.path == rel && e.line == trimmed)
            {
                continue;
            }
            bad.push(format!("{rel}: {trimmed}"));
        }
    }
    bad.sort();
    bad
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if !path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| SKIP_DIRS.contains(&n))
            {
                walk(&path, out);
            }
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

#[test]
fn no_copied_test_value_helpers() {
    let bad = scan(&workspace_root());
    assert!(bad.is_empty(), "copied test helpers:\n{}", bad.join("\n"));
}

#[test]
fn every_allowed_line_still_matches() {
    let root = workspace_root();
    let mut stale = Vec::new();
    for entry in ALLOW {
        let text = fs::read_to_string(root.join(entry.path)).expect("allowlisted file exists");
        if !text.lines().any(|line| line.trim() == entry.line) {
            stale.push(format!(
                "{}: {} ({})",
                entry.path, entry.line, entry.reason
            ));
        }
    }
    assert!(stale.is_empty(), "stale allowlist entries:\n{}", stale.join("\n"));
}

#[test]
fn detector_bites_a_copied_helper() {
    let dir = test_fixtures::process::scratch_dir("one_test_helper_home_bite");
    fs::create_dir_all(dir.join("crate/src")).expect("create crate dir");
    fs::write(
        dir.join("crate/src/lib.rs"),
        "#[cfg(test)] mod tests { fn timescale(value: u32) -> Timescale { Timescale::try_new(value).unwrap() } }\n",
    )
    .expect("write source");
    let bad = scan(&dir);
    assert_eq!(bad.len(), 1, "{bad:?}");
}

#[test]
fn detector_ignores_shared_accessors() {
    let dir = test_fixtures::process::scratch_dir("one_test_helper_home_clean");
    fs::create_dir_all(dir.join("crate/src")).expect("create crate dir");
    fs::write(
        dir.join("crate/src/lib.rs"),
        "impl X { pub fn timescale(&self) -> Timescale { self.scale } }\n",
    )
    .expect("write source");
    assert!(scan(&dir).is_empty());
}
