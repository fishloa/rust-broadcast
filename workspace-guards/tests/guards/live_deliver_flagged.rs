//! Tripwire guard (#5053): a live application that ingests MPEG-TS must not
//! select `UnitLossPolicy::Drop` (nor the enum's `Default`, which is `Drop`):
//! a damaged unit is delivered flagged (`UnitLossPolicy::DeliverFlagged`) and
//! each loss is a typed `Damage` report. `Drop` stays for strict and
//! validation users (media-doctor, dvb-conformance/compliance-probe, the fuzz
//! targets, the differential sweep).
//!
//! Scans each listed crate's non-test `src/` and its `examples/` for
//! `UnitLossPolicy::Drop` and `UnitLossPolicy::default()`. **This is a lexical
//! tripwire, not a proof**: a renamed helper, an alias or a macro can evade
//! it; code review is the real control.

use workspace_guards::scan::non_test_source;
use workspace_guards::{crate_dir, rs_files, src_files};

pub struct Crate {
    pub name: &'static str,
    /// `(path suffix, line number, needle, reason)` — reviewed, line-pinned
    /// exceptions.
    pub allow: &'static [(&'static str, usize, &'static str, &'static str)],
}

/// The needles that select the strict (drop) policy.
pub const NEEDLES: &[&str] = &["UnitLossPolicy::Drop", "UnitLossPolicy::default()"];

fn banned_in_line(line: &str) -> Option<&'static str> {
    let line = line.split("//").next().unwrap_or(line);
    NEEDLES.iter().copied().find(|needle| line.contains(needle))
}

fn check(c: &Crate, files: &[(String, String)]) -> Vec<String> {
    let mut violations = Vec::new();
    let mut used = vec![false; c.allow.len()];
    for (path, src) in files {
        let code = non_test_source(src);
        for (index, line) in code.lines().enumerate() {
            let Some(needle) = banned_in_line(line) else {
                continue;
            };
            if let Some(slot) = c
                .allow
                .iter()
                .position(|a| path.ends_with(a.0) && a.1 == index + 1 && a.2 == needle)
            {
                used[slot] = true;
                continue;
            }
            violations.push(format!(
                "{}:{}/{}: `{needle}` (use UnitLossPolicy::DeliverFlagged)",
                c.name,
                path,
                index + 1
            ));
        }
    }
    for (a, u) in c.allow.iter().zip(&used) {
        if !*u {
            violations.push(format!("{}: stale ALLOW entry: ({}, {})", c.name, a.0, a.1));
        }
    }
    violations
}

#[test]
fn live_applications_never_select_drop() {
    let mut violations = Vec::new();
    for c in crate::live_deliver_flagged_data::TABLE {
        let mut files = src_files(c.name);
        assert!(!files.is_empty(), "{}: no source files under src/", c.name);
        let examples = crate_dir(c.name).join("examples");
        for path in rs_files(&examples) {
            let rel = path
                .strip_prefix(&crate_dir(c.name))
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            let src = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {rel}: {e}"));
            files.push((rel, src));
        }
        violations.extend(check(c, &files));
    }
    assert!(
        violations.is_empty(),
        "a live application selects UnitLossPolicy::Drop (#5053): deliver a damaged TS unit flagged:\n{}",
        violations.join("\n")
    );
}

#[test]
fn table_names_are_workspace_members() {
    for c in crate::live_deliver_flagged_data::TABLE {
        assert!(
            workspace_guards::workspace_members()
                .iter()
                .any(|m| m == c.name),
            "{} is not a workspace member",
            c.name
        );
    }
}

#[test]
fn scanner_catches_both_shapes_and_ignores_tests() {
    let src = "fn a() -> UnitLossPolicy { UnitLossPolicy::Drop }\n\
               const D: UnitLossPolicy = UnitLossPolicy::default();\n\
               #[cfg(test)]\nmod tests {\n    const X: UnitLossPolicy = UnitLossPolicy::Drop;\n}\n\
               // UnitLossPolicy::Drop in a comment\n";
    let code = non_test_source(src);
    let hits: Vec<_> = code.lines().filter_map(banned_in_line).collect();
    assert_eq!(hits.len(), 2, "{hits:?}");
}
