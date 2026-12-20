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
        "dvb-ci-runtime/src/slot_mux.rs",
        "pub mod test_reference {",
        "#5110 model-test reference ca_pmt mapping: a copy of the mux's internal MappedPmt mapping, built only under the test-seams feature; the model test and the ci_slot_mux fuzz target rebuild the expected ca_pmt bytes with it",
    ),
    (
        "dvb-ci-runtime/src/slot_mux.rs",
        "pub fn seed_stream_counter(&mut self, slot_pid: Pid, issued: u64) {",
        "#5110 model-test exhaustion seam: moves a slot PID's write-sequence stream to a 48-bit counter position (SequenceExhausted is otherwise unreachable); test-seams only",
    ),
    (
        "dvb-ci-runtime/src/slot_mux.rs",
        "pub fn seed_stream_delivered(&mut self, slot_pid: Pid, delivered: u64) {",
        "#5110 model-test exhaustion seam: sets an exhausted stream's drain position short of its watermark (the timeout release path); test-seams only",
    ),
    (
        "dvb-ci-runtime/src/slot_mux.rs",
        "pub fn stream_issued(&self, slot_pid: Pid) -> u64 {",
        "#5110 model-test probe: the mux's highest issued counter for a slot PID, so the model asserts its stream accounting; test-seams only",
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
    line.contains("feature = \"test-") || line.contains("feature=\"test-")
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

fn find_in_source(source: &str, relative: &str) -> Vec<String> {
    let lines: Vec<&str> = source.lines().collect();
    let mut hits = Vec::new();
    let mut cfg = String::new();
    let mut index = 0;
    while index < lines.len() {
        let line = lines[index].trim();
        if line.starts_with("#[cfg(") {
            cfg = line.to_owned();
            while !cfg.contains(")]") && index + 1 < lines.len() {
                index += 1;
                cfg.push(' ');
                cfg.push_str(lines[index].trim());
            }
            index += 1;
            continue;
        }
        if line.is_empty() || line.starts_with("///") || line.starts_with('#') {
            index += 1;
            continue;
        }
        if is_test_feature_cfg(&cfg)
            && line.starts_with("pub ")
            && !line.starts_with("pub(crate)")
            && !allowed(relative, line)
        {
            hits.push(format!("{}:{}: {}", relative, index + 1, line));
        }
        if is_test_feature_cfg(&cfg) && (line.starts_with("impl ") || line.starts_with("mod ")) {
            let mut depth = 0usize;
            let mut started = false;
            for (offset, body) in lines.iter().enumerate().skip(index) {
                let body = body.trim();
                if body.starts_with("pub ")
                    && !body.starts_with("pub(crate)")
                    && !allowed(relative, body)
                {
                    hits.push(format!("{}:{}: {}", relative, offset + 1, body));
                }
                depth += body.matches('{').count();
                depth = depth.saturating_sub(body.matches('}').count());
                if body.contains('{') {
                    started = true;
                }
                if started && depth == 0 {
                    break;
                }
            }
        }
        cfg.clear();
        index += 1;
    }
    hits
}

fn find_violations(root: &Path) -> Vec<String> {
    let mut hits = Vec::new();
    for file in rs_files(root) {
        let relative = display_path(&file);
        let source = std::fs::read_to_string(&file).expect("read source");
        hits.extend(find_in_source(&source, &relative));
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

#[test]
fn the_scanner_sees_doc_lines_bodies_and_multiline_cfg() {
    let source = "#[cfg(any(
    feature = \"whip\",
    feature = \"test-hooks\"
))]
/// A documented seam.
pub fn documented() {}
#[cfg(feature = \"test-seams\")]
mod nested {
    /// Inside.
    pub fn inside() {}
}
#[cfg(all(test, feature = \"test-hooks\"))]
impl Thing {
    pub fn method(&self) {}
    pub(crate) fn private_method(&self) {}
}
";
    let hits = find_in_source(source, "example/src/seams.rs");
    assert_eq!(hits.len(), 3, "unexpected hits: {hits:?}");
    assert!(hits.iter().any(|hit| hit.contains("documented")));
    assert!(hits.iter().any(|hit| hit.contains("inside")));
    assert!(hits.iter().any(|hit| hit.contains("method")));
}
