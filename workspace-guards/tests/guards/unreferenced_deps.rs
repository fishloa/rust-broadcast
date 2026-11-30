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
