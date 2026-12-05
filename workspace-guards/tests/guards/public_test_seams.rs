//! Guard: no published crate's `src/` exposes a `pub` item from a `test-*`
//! feature. Feature-gated public test seams are published API for semver
//! purposes (#4799); seams belong in `#[cfg(test)]` crate-private code.

use std::path::{Path, PathBuf};

use workspace_guards::{crate_dir, rs_files, workspace_members};

/// Exact public items still under a `test-*` feature, each with the owner and
/// the issue that removes it. The list only shrinks.
const ALLOW: &[(&str, &str, &str)] = &[
    (
        "webrtc-runtime/src/media/transport.rs",
        "pub fn with_certificate_for_test",
        "WHIP test identity; audit-26 #4566 moves it behind the crate-private test surface",
    ),
    (
        "webrtc-runtime/src/media/transport.rs",
        "pub fn force_next_timer_error",
        "fault injection for transport tests; audit-26 #4566",
    ),
    (
        "webrtc-runtime/src/media/transport.rs",
        "pub fn force_stuck_timer",
        "fault injection for transport tests; audit-26 #4566",
    ),
    (
        "webrtc-runtime/src/media/transport.rs",
        "pub fn certificate_fingerprint",
        "test-only DTLS identity rendering; audit-26 #4566",
    ),
    (
        "webrtc-runtime/src/media/mod.rs",
        "pub use transport::certificate_fingerprint;",
        "re-export of the test-only DTLS renderer; audit-26 #4566",
    ),
    (
        "media-plane/src/ts_session.rs",
        "pub mod test_support {",
        "documented test-support facade for downstream harnesses (not a seam)",
    ),
    (
        "broadcast-client/src/session.rs",
        "pub fn buffer_input_log",
        "test observation of buffered input; audit-26 #4566",
    ),
    (
        "rtsp-runtime/src/lib.rs",
        "pub mod fuzz_support;",
        "fuzz-target support module, built only under the fuzz feature",
    ),
    (
        "media-doctor/src/container_codec.rs",
        "pub fn check_container_codec",
        "test-support hook for the container-codec oracle; audit-26 #4566",
    ),
    (
        "media-doctor/src/lib.rs",
        "pub use container_codec::check_container_codec;",
        "re-export of the test-support oracle; audit-26 #4566",
    ),
    (
        "media-doctor/src/lib.rs",
        "pub fn run_all",
        "test-support diagnostic driver; audit-26 #4566",
    ),
    (
        "media-doctor/src/diagnostics/codec_common.rs",
        "pub fn from_ts",
        "test-support TS diagnostic constructor; audit-26 #4566",
    ),
];

fn is_test_feature_cfg(line: &str) -> bool {
    line.contains("#[cfg(")
        && (line.contains("feature = \"test-") || line.contains("feature=\"test-"))
}

fn display_path(path: &Path) -> String {
    path.strip_prefix(workspace_guards::workspace_root())
        .unwrap_or(path)
        .display()
        .to_string()
}

fn allowed(relative: &str, item: &str) -> bool {
    ALLOW
        .iter()
        .any(|(file, needle, _)| relative.ends_with(file) && item.contains(needle))
}

fn find_violations(root: &Path) -> Vec<String> {
    let mut hits = Vec::new();
    for file in rs_files(root) {
        let relative = display_path(&file);
        let source = std::fs::read_to_string(&file).expect("read source");
        let lines: Vec<&str> = source.lines().collect();
        for (index, line) in lines.iter().enumerate() {
            if !is_test_feature_cfg(line) {
                continue;
            }
            for next in lines.iter().skip(index + 1).take(4) {
                let item = next.trim();
                if item.is_empty() || item.starts_with('#') {
                    continue;
                }
                if item.starts_with("pub ")
                    && !item.starts_with("pub(crate)")
                    && !allowed(&relative, item)
                {
                    hits.push(format!("{relative}:{}: {item}", index + 2));
                }
                break;
            }
        }
    }
    hits
}

#[test]
fn no_public_test_feature_items() {
    let mut hits = Vec::new();
    for member in workspace_members() {
        hits.extend(find_violations(&crate_dir(&member).join("src")));
    }
    hits.sort();
    assert!(
        hits.is_empty(),
        "public test-feature items: {}",
        hits.join("\n")
    );
}

#[test]
fn allowlist_entries_still_name_real_items() {
    let mut hits = Vec::new();
    for (file, needle, reason) in ALLOW {
        let path: PathBuf = workspace_guards::workspace_root().join(file);
        let source = std::fs::read_to_string(&path).expect("read allowlisted source");
        if !source.lines().any(|line| line.contains(needle)) {
            hits.push(format!("{file}: {needle} ({reason})"));
        }
    }
    assert!(
        hits.is_empty(),
        "stale allowlist entries: {}",
        hits.join("\n")
    );
}
