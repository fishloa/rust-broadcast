//! Guard: shipped release plans, audits and runbooks live under `docs/history/`.

use std::process::Command;

/// Files allowed directly under `docs/`. One-off documents of a shipped wave
/// are not allowed here: add them under `docs/history/` instead. An in-flight
/// release's pair file must be added to this list while it is in flight.
const ALLOWED_ROOT_FILES: &[&str] = &[
    "API-CONVENTIONS.md",
    "ARCHITECTURE.md",
    "AUDIT-LEDGER.md",
    "CLI-STANDARD.md",
    "CRATE-ACCEPTANCE.md",
    "CONTRIBUTING.md",
    "crates-index.toml",
    "CRATES.md",
    "demux-damage-matrix.md",
    "DESCRIPTOR-ACCEPTANCE.md",
    "DOC-STANDARD.md",
    "ENGINES.md",
    "extending.md",
    "FIXTURES.md",
    "GETTING-STARTED.md",
    "HLS-SUPPORT.md",
    "PROTOCOLS.md",
    "README.md",
    "RELEASE-AUDIT.md",
    "RELEASE-DOCS.md",
    "release-plan-2026-12-04.pairs",
    "release-plan-2026-12-04b.pairs",
    "STANDARDS.md",
    "WHAT-TO-USE.md",
];

/// Tracked files directly under `docs/`; untracked scratch such as
/// `docs/.DS_Store` is none of this guard's business.
fn tracked_root_files() -> Vec<String> {
    let output = Command::new("git")
        .args(["-C"])
        .arg(workspace_guards::workspace_root())
        .args(["ls-files", "-z", "docs/"])
        .output()
        .expect("run git ls-files docs/");
    assert!(output.status.success(), "git ls-files docs/ failed");
    let mut names: Vec<String> = output
        .stdout
        .split(|byte| *byte == 0)
        .filter_map(|entry| std::str::from_utf8(entry).ok())
        .filter_map(|entry| entry.strip_prefix("docs/"))
        .filter(|name| !name.is_empty() && !name.contains('/'))
        .map(str::to_owned)
        .collect();
    names.sort();
    names
}

#[test]
fn shipped_release_documents_are_not_in_docs_root() {
    let unexpected: Vec<_> = tracked_root_files()
        .into_iter()
        .filter(|name| !ALLOWED_ROOT_FILES.iter().any(|allowed| *allowed == name))
        .collect();
    assert!(
        unexpected.is_empty(),
        "shipped one-off documents in docs/ root: {} (move shipped waves to docs/history/; \
         allowlist in-flight release pair files in ALLOWED_ROOT_FILES)",
        unexpected.join(", ")
    );
}

#[test]
fn allowlist_names_existing_docs_root_files() {
    let tracked = tracked_root_files();
    let missing: Vec<_> = ALLOWED_ROOT_FILES
        .iter()
        .filter(|name| !tracked.iter().any(|entry| entry == **name))
        .collect();
    assert!(missing.is_empty(), "stale docs root allowlist: {missing:?}");
}
