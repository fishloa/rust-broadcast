//! Audit 18, finding 12 (#2696) and #4799: multimux's test seams are private.
//! `src/lib.rs` declares `mod test_seam` under `cfg(test)`; every seam is
//! `pub(crate)` at most, so none of them is published API.

use std::fs;
use std::path::Path;

fn read(name: &str) -> String {
    fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join(name))
        .expect("read source file")
}

#[test]
fn no_public_test_seam_hub() {
    let lib = read("lib.rs");
    assert!(
        !lib.contains("mod test_seam"),
        "the test-seam hub must be deleted"
    );
    assert!(
        !lib.contains("pub mod ingest_golden"),
        "the golden recorder must not be public"
    );
    assert!(
        !lib.contains("pub mod webrtc_ice"),
        "the old `webrtc_ice` seam module is folded into crate-private helpers"
    );
}

#[test]
fn every_seam_definition_is_private_and_gated_on_test() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    source_files(&src, &mut files);
    let mut gated = 0;
    let mut hits = Vec::new();
    for path in files {
        let text = fs::read_to_string(&path).expect("read source file");
        let mut gate = String::new();
        for (n, line) in text.lines().enumerate() {
            let t = line.trim();
            if t.starts_with("#[cfg(") {
                gate = t.to_string();
            } else if t.contains("fn ") && t.contains("_for_test") && t.contains("pub") {
                if gate.contains("test") && t.contains("pub(crate)") {
                    gated += 1;
                } else {
                    hits.push(format!("{}:{}: {}", path.display(), n + 1, t));
                }
            } else if !t.starts_with("#[") && !t.starts_with("///") && !t.is_empty() {
                gate.clear();
            }
        }
    }
    assert!(gated > 0, "the scan found no seam definitions to check");
    assert!(
        hits.is_empty(),
        "a seam is public or not test-gated:\n{}",
        hits.join("\n")
    );
}

fn source_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    for entry in fs::read_dir(dir).expect("read src dir") {
        let path = entry.expect("dir entry").path();
        if path.is_dir() {
            if !path.to_string_lossy().contains("/seam_tests/") {
                source_files(&path, out);
            }
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}
