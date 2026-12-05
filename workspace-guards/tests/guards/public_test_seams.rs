//! Guard: `multimux` must not expose test seams from its published surface.

use std::path::Path;

use workspace_guards::{crate_dir, rs_files};

const FORBIDDEN_DOC_HIDDEN: &str = "#[doc(hidden)]";
const TEST_FEATURES: [&str; 2] = ["test-seams", "test-hooks"];
const SEAM_NAMES: [&str; 3] = ["for_test", "test_seam", "ingest_golden"];

fn public_line(item: &str) -> bool {
    let trimmed = item.trim_start();
    trimmed.starts_with("pub ") && !trimmed.starts_with("pub(crate)")
}

fn find_violations(source: &str) -> Vec<String> {
    let lines: Vec<&str> = source.lines().collect();
    let mut hits = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        if line.trim() == FORBIDDEN_DOC_HIDDEN {
            let next = lines.get(index + 1).copied().unwrap_or_default();
            if public_line(next) {
                hits.push(format!("{}: {}", index + 2, next.trim()));
            }
        }
        if TEST_FEATURES.iter().any(|feature| line.contains(feature)) && line.contains("#[cfg(") {
            for next in lines.iter().skip(index + 1).take(4) {
                if next.trim().is_empty() || next.trim().starts_with('#') {
                    continue;
                }
                if public_line(next) && SEAM_NAMES.iter().any(|name| next.contains(name)) {
                    hits.push(format!("{}: {}", index + 2, next.trim()));
                }
                break;
            }
        }
    }
    hits
}

#[test]
fn multimux_has_no_public_test_seams() {
    let root = crate_dir("multimux").join("src");
    let mut hits = Vec::new();
    for file in rs_files(&root) {
        let source = std::fs::read_to_string(&file).expect("read source");
        for hit in find_violations(&source) {
            hits.push(format!("{}: {}", display_path(&file), hit));
        }
    }
    assert!(
        hits.is_empty(),
        "public test seams in multimux/src: {}",
        hits.join("\n")
    );
}

fn display_path(path: &Path) -> String {
    path.strip_prefix(workspace_guards::workspace_root())
        .unwrap_or(path)
        .display()
        .to_string()
}
