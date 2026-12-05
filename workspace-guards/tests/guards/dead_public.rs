//! Public items in the binary-support crates with no consumer outside their
//! crate, and small helpers that must have one home.
//!
//! The sweep in #4795 found no user for these items anywhere in the workspace,
//! its examples, fuzz targets or tools. A name that comes back is dead weight
//! again; the duplicate table keeps a helper from being copied into a second
//! test module.

use workspace_guards::{crate_dir, rs_files};

use crate::dead_public_data::{DEAD, DUPLICATE_HOME};

fn source_files(crate_name: &str) -> Vec<std::path::PathBuf> {
    let dir = crate_dir(crate_name);
    rs_files(&dir)
        .into_iter()
        .filter(|path| !path.components().any(|c| c.as_os_str() == "target"))
        .collect()
}

fn production_source(text: &str) -> &str {
    text.split("#[cfg(test)]").next().unwrap_or(text)
}

#[test]
fn dead_public_items_are_gone() {
    let mut failures = Vec::new();
    for item in DEAD {
        for crate_name in item.crates {
            for path in source_files(crate_name) {
                let Ok(text) = std::fs::read_to_string(&path) else {
                    continue;
                };
                if production_source(&text).contains(item.declaration) {
                    failures.push(format!(
                        "{} still declares `{}` in {}",
                        crate_name,
                        item.declaration,
                        path.display()
                    ));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn duplicated_helpers_have_one_home() {
    let crates = ["media-doctor"];
    let mut failures = Vec::new();
    for (helper, home) in DUPLICATE_HOME {
        let mut declarations = Vec::new();
        for crate_name in crates {
            for path in source_files(crate_name) {
                let Ok(text) = std::fs::read_to_string(&path) else {
                    continue;
                };
                if text.contains(&format!("fn {helper}(")) {
                    declarations.push((path, text));
                }
            }
        }
        let wrong_home: Vec<_> = declarations
            .iter()
            .filter(|(path, _)| !path.ends_with(home))
            .map(|(path, _)| path.display().to_string())
            .collect();
        if declarations.len() != 1 || !wrong_home.is_empty() {
            failures.push(format!(
                "{helper} must be declared once in {home}; found {} declaration(s){}",
                declarations.len(),
                if wrong_home.is_empty() {
                    String::new()
                } else {
                    format!(" outside: {}", wrong_home.join(", "))
                }
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
