//! Guard: nothing in the workspace asks the system for a temporary directory
//! except `test-fixtures/src/scratch.rs`, the one mechanism that removes what
//! it creates (`test_fixtures::process::scratch_dir`, a guard whose `Drop`
//! removes the tree).
//!
//! Scans every `.rs` of every workspace member (`src/`, `tests/`, `benches/`,
//! `examples/`) plus the out-of-workspace `demo/`, `fuzz/` and
//! `tools/differential-sweep/` roots, and fails on `temp_dir` (the standard
//! library call and any local helper named after it), a `/tmp` literal and
//! `tempfile::`. A member in `EXEMPT` is skipped, with its reason.
//!
//! **This is a lexical tripwire, not a proof.** A directory built from an
//! environment variable evades it; code review is the real control.

use std::fs;
use std::path::Path;

use workspace_guards::{rs_files, workspace_members, workspace_root};

use crate::common::assert_names_are_members;
use crate::scratch_data::{EXEMPT, EXTRA_ROOTS, HELPER_FILE, SELF_FILES};

const NEEDLES: &[&str] = &[
    "temp_dir",
    "/tmp",
    "tempfile::",
    "CARGO_TARGET_TMPDIR",
    "../target",
];

fn hits(rel: &str, text: &str) -> Vec<String> {
    if rel == HELPER_FILE || SELF_FILES.contains(&rel) {
        return Vec::new();
    }
    let mut found = Vec::new();
    for (index, line) in text.lines().enumerate() {
        if let Some(needle) = NEEDLES.iter().find(|n| line.contains(**n)) {
            found.push(format!("{rel}:{}: `{needle}`: {}", index + 1, line.trim()));
        }
    }
    found
}

fn scan_root(root: &Path, out: &mut Vec<String>) -> usize {
    if !root.is_dir() {
        return 0;
    }
    let mut scanned = 0;
    for path in rs_files(root) {
        let rel = path
            .strip_prefix(workspace_root())
            .expect("under the workspace root")
            .to_string_lossy()
            .replace('\\', "/");
        if rel.contains("/target/") {
            continue;
        }
        let text = fs::read_to_string(&path).expect("read source");
        out.extend(hits(&rel, &text));
        scanned += 1;
    }
    scanned
}

#[test]
fn no_scratch_outside_the_scratch_helper() {
    let mut bad = Vec::new();
    let mut scanned = 0;
    for member in workspace_members() {
        if EXEMPT.iter().any(|(name, _)| *name == member) {
            continue;
        }
        scanned += scan_root(&workspace_root().join(&member), &mut bad);
    }
    for root in EXTRA_ROOTS {
        scanned += scan_root(&workspace_root().join(root), &mut bad);
    }
    assert!(scanned > 1000, "the scan saw only {scanned} files");
    assert!(
        bad.is_empty(),
        "scratch must come from test_fixtures::process::scratch_dir, never the system temporary \
         directory:\n{}",
        bad.join("\n")
    );
}

#[test]
fn exempt_names_are_workspace_members() {
    let names: Vec<&str> = EXEMPT.iter().map(|(name, _)| *name).collect();
    assert_names_are_members("scratch", &names);
}

#[test]
fn the_helper_file_exists() {
    assert!(workspace_root().join(HELPER_FILE).is_file());
}

#[test]
fn detector_bites_every_banned_shape() {
    for line in [
        "let d = std::env::temp_dir().join(\"x\");",
        "let d = env::temp_dir();",
        "fn temp_dir(tag: &str) -> PathBuf {",
        "let p = \"/tmp/out.ts\";",
        "let f = tempfile::tempdir();",
        "let d = env!(\"CARGO_TARGET_TMPDIR\");",
        "let d = root.join(\"../target/scratch\");",
    ] {
        assert_eq!(hits("some-crate/tests/x.rs", line).len(), 1, "{line}");
    }
}

#[test]
fn detector_passes_the_helper_and_clean_code() {
    assert!(hits("some-crate/tests/x.rs", "let d = scratch_dir(\"x\");").is_empty());
    assert!(hits(HELPER_FILE, "std::env::temp_dir()").is_empty());
}
