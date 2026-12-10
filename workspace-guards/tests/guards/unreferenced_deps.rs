//! A normal dependency that nothing under its crate's `src/` names is a
//! dev-dependency in disguise (audit 24 #4414): it widens every consumer's
//! build for code only tests or examples use. Reads `cargo metadata
//! --no-deps --offline` for the root workspace and greps each member's
//! `src/` (test modules included: the lexer cannot tell them apart reliably)
//! for the dependency's library name as a path or import.
//! Optional dependencies are skipped (a feature decides them); the
//! `EXEMPT` list names the dependencies that exist for another reason.

use std::collections::BTreeSet;
use std::process::Command;

use serde_json::Value;
use workspace_guards::{rs_files, workspace_root};

use crate::unreferenced_deps_data::EXEMPT;

fn metadata() -> Value {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
    let out = Command::new(cargo)
        .args([
            "metadata",
            "--format-version",
            "1",
            "--no-deps",
            "--offline",
        ])
        .arg("--manifest-path")
        .arg(workspace_root().join("Cargo.toml"))
        .output()
        .expect("run cargo metadata");
    assert!(out.status.success(), "cargo metadata failed");
    serde_json::from_slice(&out.stdout).expect("parse cargo metadata")
}

fn references(text: &str, lib: &str) -> bool {
    let bytes = text.as_bytes();
    let mut from = 0;
    while let Some(offset) = text[from..].find(lib) {
        let begin = from + offset;
        let end = begin + lib.len();
        let before_ok =
            begin == 0 || !(bytes[begin - 1].is_ascii_alphanumeric() || bytes[begin - 1] == b'_');
        let after = text[end..].trim_start();
        if before_ok
            && (after.starts_with("::")
                || after.starts_with(';')
                || after.starts_with(',')
                || after.starts_with('}')
                || after.starts_with("as "))
        {
            return true;
        }
        from = end;
    }
    false
}

#[test]
fn every_normal_dependency_is_named_by_source() {
    let meta = metadata();
    let mut problems = Vec::new();
    for package in meta["packages"].as_array().map_or(&[][..], Vec::as_slice) {
        let member = package["name"].as_str().unwrap_or_default();
        let dir = std::path::Path::new(package["manifest_path"].as_str().unwrap_or_default())
            .parent()
            .map(std::path::Path::to_path_buf)
            .unwrap_or_default();
        let sources: Vec<String> = rs_files(&dir.join("src"))
            .into_iter()
            .filter_map(|path| std::fs::read_to_string(path).ok())
            .collect();
        let exempt: BTreeSet<&str> = EXEMPT
            .iter()
            .filter(|(m, _, _)| *m == member)
            .map(|(_, k, _)| *k)
            .collect();
        for dep in package["dependencies"]
            .as_array()
            .map_or(&[][..], Vec::as_slice)
        {
            if dep["kind"].as_str().is_some() || dep["optional"].as_bool().unwrap_or(false) {
                continue;
            }
            let name = dep["rename"]
                .as_str()
                .or(dep["name"].as_str())
                .unwrap_or_default();
            if exempt.contains(name) {
                continue;
            }
            let lib = name.replace('-', "_");
            if !sources.iter().any(|text| references(text, &lib)) {
                problems.push(format!("{member}: {name}"));
            }
        }
    }
    assert!(
        problems.is_empty(),
        "normal dependencies no source names (move to [dev-dependencies] or add a reasoned EXEMPT entry):\n{}",
        problems.join("\n")
    );
}

/// Dependencies deleted by the audit-26 dead-weight sweep. Every name was
/// proved unused across workspace sources, tests, examples, fuzz, tools and
/// demo before deletion (`cargo machete --with-metadata`, `cargo +nightly
/// udeps`, plus a workspace-wide grep); this list keeps them from creeping
/// back under a stale feature or a documentation-only mention.
const DELETED: &[(&str, &str, &str)] = &[
    (
        "container-probe",
        "mpeg-ps",
        "the PS drift guard pins mpeg-pes::PACKET_START_CODE_PREFIX, not mpeg-ps",
    ),
    (
        "media-plane",
        "serde",
        "the serde feature's only user, TsHlsIdrFallback's Deserialize, was removed",
    ),
    (
        "test-harness",
        "headers",
        "no source, example or test names a headers type; the word only appears in prose",
    ),
    (
        "differential-sweep",
        "dash-runtime",
        "the sweep's source names no dash-runtime item in either arm",
    ),
];

#[test]
fn deleted_dependency_entries_are_nonempty_and_name_live_members() {
    assert!(!DELETED.is_empty());
    let meta = metadata();
    let members: Vec<&str> = meta["packages"]
        .as_array()
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .filter_map(|package| package["name"].as_str())
        .collect();
    for (member, dep, reason) in DELETED {
        assert!(!reason.is_empty(), "{member}: {dep}");
        if *member == "differential-sweep" {
            continue; // detached helper crate, not in cargo metadata
        }
        assert!(members.contains(member), "{member} is not a workspace member");
    }
}

#[test]
fn deleted_dependencies_stay_deleted() {
    let meta = metadata();
    let mut problems = Vec::new();
    for package in meta["packages"].as_array().map_or(&[][..], Vec::as_slice) {
        let member = package["name"].as_str().unwrap_or_default();
        for (name, _, reason) in DELETED {
            if *name != member {
                continue;
            }
            let present = package["dependencies"]
                .as_array()
                .map_or(false, |deps| {
                    deps.iter().any(|dep| {
                        dep["name"].as_str() == Some(*name)
                            || dep["rename"].as_str() == Some(*name)
                    })
                });
            if present {
                problems.push(format!("{member}: {name} ({reason})"));
            }
        }
    }
    assert!(
        problems.is_empty(),
        "dependencies deleted as dead weight came back:\n{}",
        problems.join("\n")
    );
    let sweep = std::fs::read_to_string(
        workspace_root().join("tools/differential-sweep/Cargo.toml"),
    )
    .expect("read differential-sweep manifest");
    assert!(
        !sweep.contains("dash-runtime"),
        "the differential sweep no longer uses dash-runtime"
    );
}
