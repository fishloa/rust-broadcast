//! Guard: shipped release plans, audits and runbooks live under `docs/history/`.

/// Files allowed directly under `docs/`. One-off documents of a shipped wave
/// are not allowed here: add them under `docs/history/` instead.
const ALLOWED_ROOT_FILES: &[&str] = &[
    "API-CONVENTIONS.md",
    "AUDIT-LEDGER.md",
    "CLI-STANDARD.md",
    "CRATE-ACCEPTANCE.md",
    "crates-index.toml",
    "CRATES.md",
    "demux-damage-matrix.md",
    "DESCRIPTOR-ACCEPTANCE.md",
    "DOC-STANDARD.md",
    "extending.md",
    "FIXTURES.md",
    "HLS-SUPPORT.md",
    "IDEAS.md",
    "migration-notes-downstream.md",
    "MIGRATION-UNRELEASED.md",
    "README.md",
    "RELEASE-AUDIT.md",
    "RELEASE-DOCS.md",
    "release-plan-2026-12-04.pairs",
    "release-plan-2026-12-04b.pairs",
    "STANDARDS.md",
];

#[test]
fn shipped_release_documents_are_not_in_docs_root() {
    let root = workspace_guards::workspace_root().join("docs");
    let mut unexpected = Vec::new();
    for entry in std::fs::read_dir(&root).expect("read docs root") {
        let entry = entry.expect("read docs entry");
        let path = entry.path();
        if path.is_dir() {
            continue;
        }
        let name = path.file_name().expect("file name").to_string_lossy();
        if !ALLOWED_ROOT_FILES.iter().any(|allowed| *allowed == name) {
            unexpected.push(name.into_owned());
        }
    }
    unexpected.sort();
    assert!(
        unexpected.is_empty(),
        "shipped one-off documents in docs/ root: {} (move them to docs/history/)",
        unexpected.join(", ")
    );
}

#[test]
fn allowlist_names_existing_docs_root_files() {
    let root = workspace_guards::workspace_root().join("docs");
    let missing: Vec<_> = ALLOWED_ROOT_FILES
        .iter()
        .filter(|name| !root.join(name).is_file())
        .collect();
    assert!(missing.is_empty(), "stale docs root allowlist: {missing:?}");
}
