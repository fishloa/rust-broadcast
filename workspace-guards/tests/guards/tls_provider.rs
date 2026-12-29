//! Lexical tripwire: one rustls crypto provider, taken in one place.
//!
//! `rtsp_runtime::tls_provider::crypto_provider` is the only caller of a rustls
//! `default_provider`. The process-default builders (`ClientConfig::builder()`,
//! `ServerConfig::builder()`, `WebPkiServerVerifier::builder(`, `WebPkiClientVerifier::builder(`)
//! take the process default, which panics whenever more than one provider is linked, and rustls
//! 0.23.49 deprecates them. Both are banned in every Rust file of a crate that depends on the
//! rustls stack, tests and examples included. A tripwire is lexical, not a proof: a call split
//! across lines, or reached through a wrapper, can evade it.

use workspace_guards::scan::blank_comments_and_strings;
use workspace_guards::{crate_dir, rs_files, workspace_root};

pub struct Crate {
    pub name: &'static str,
}

const BANNED: [&str; 4] = [
    "ClientConfig::builder()",
    "ServerConfig::builder()",
    "WebPkiServerVerifier::builder(",
    "WebPkiClientVerifier::builder(",
];

const HOME_ONLY: [&str; 2] = ["ring::default_provider", "aws_lc_rs::default_provider"];

const PROVIDER_HOME: &str = "rtsp-runtime/src/tls_provider.rs";

const RUSTLS_STACK: [&str; 4] = ["rustls", "tokio-rustls", "hyper-rustls", "reqwest"];

fn rust_sources(name: &str) -> Vec<(String, String)> {
    let root = crate_dir(name);
    rs_files(&root)
        .into_iter()
        .filter(|p| !p.starts_with(root.join("target")))
        .map(|p| {
            let text = std::fs::read_to_string(&p).expect("read source");
            let rel = p
                .strip_prefix(workspace_root())
                .expect("under the workspace")
                .to_string_lossy()
                .replace('\\', "/");
            (rel, text)
        })
        .collect()
}

fn problems_in(files: &[(String, String)]) -> Vec<String> {
    let mut hits = Vec::new();
    for (path, text) in files {
        for (no, line) in blank_comments_and_strings(text).lines().enumerate() {
            if let Some(call) = BANNED.iter().find(|b| line.contains(*b)) {
                hits.push(format!(
                    "{path}:{}: `{call}` bypasses the one provider; use `builder_with_provider(rtsp_runtime::tls_provider::crypto_provider())`",
                    no + 1
                ));
            }
            if let Some(call) = HOME_ONLY.iter().find(|b| line.contains(*b)) {
                if path != PROVIDER_HOME {
                    hits.push(format!(
                        "{path}:{}: `{call}` is taken only in {PROVIDER_HOME}",
                        no + 1
                    ));
                }
            }
        }
    }
    hits
}

/// The dependency key a manifest line declares (`rustls = ...`, or the
/// `[dependencies.rustls]` table form), if it is a rustls-stack dependency.
fn declared_stack_dep(line: &str) -> Option<&'static str> {
    let t = line.trim_start();
    if t.starts_with('#') {
        return None;
    }
    if let Some(rest) = t.strip_prefix('[') {
        let table = rest.trim_end_matches(']');
        let key = table.rsplit_once("dependencies.")?.1;
        return RUSTLS_STACK.iter().copied().find(|k| *k == key);
    }
    let key: String = t
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    RUSTLS_STACK.iter().copied().find(|k| *k == key)
}

fn manifest_declares_stack(name: &str) -> bool {
    let manifest = crate_dir(name).join("Cargo.toml");
    let text = std::fs::read_to_string(&manifest)
        .unwrap_or_else(|e| panic!("read {}: {e}", manifest.display()));
    text.lines().any(|l| declared_stack_dep(l).is_some())
}

#[test]
fn no_deprecated_provider_call_and_one_provider_home() {
    let mut hits = Vec::new();
    for c in crate::tls_provider_data::TABLE {
        let files = rust_sources(c.name);
        assert!(!files.is_empty(), "{}: no Rust files", c.name);
        hits.extend(problems_in(&files));
    }
    assert!(
        hits.is_empty(),
        "TLS provider guard violation(s): {hits:#?}"
    );
}

#[test]
fn table_names_are_workspace_members() {
    let names: Vec<&str> = crate::tls_provider_data::TABLE
        .iter()
        .map(|c| c.name)
        .collect();
    crate::common::assert_names_are_members("tls_provider", &names);
}

#[test]
fn table_covers_every_rustls_dependent() {
    let members = workspace_guards::workspace_members();
    let mut problems = Vec::new();
    for m in &members {
        if m == "workspace-guards" {
            continue;
        }
        let listed = crate::tls_provider_data::TABLE.iter().any(|c| c.name == m);
        let declares = manifest_declares_stack(m);
        if declares && !listed {
            problems.push(format!(
                "tls_provider: `{m}` declares a rustls-stack dependency but is not in the table"
            ));
        }
        if listed && !declares {
            problems.push(format!(
                "tls_provider: `{m}` is in the table but declares no rustls-stack dependency"
            ));
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn detector_flags_deprecated_calls_in_any_file_and_allows_an_explicit_provider() {
    let files = vec![(
        "tests/a.rs".to_string(),
        "fn a() {\n    let c = rustls::ClientConfig::builder().with_no_client_auth();\n    let s = rustls::ServerConfig::builder_with_provider(p()).with_no_client_auth();\n    let t = rustls::ServerConfig::builder();\n    let v = WebPkiClientVerifier::builder(roots);\n}\n"
            .to_string(),
    )];
    let hits = problems_in(&files).join("\n");
    assert!(hits.contains("tests/a.rs:2"), "{hits}");
    assert!(!hits.contains("tests/a.rs:3"), "{hits}");
    assert!(hits.contains("tests/a.rs:4"), "{hits}");
    assert!(hits.contains("tests/a.rs:5"), "{hits}");
}

#[test]
fn detector_allows_the_default_provider_only_in_its_home() {
    let literal = "fn p() { rustls::crypto::ring::default_provider() }\n".to_string();
    let elsewhere = vec![("multimux/src/a.rs".to_string(), literal.clone())];
    assert!(
        problems_in(&elsewhere)
            .join("\n")
            .contains("multimux/src/a.rs:1")
    );
    let home = vec![(PROVIDER_HOME.to_string(), literal)];
    assert!(problems_in(&home).is_empty());
}

#[test]
fn declared_stack_dep_reads_inline_and_table_forms() {
    assert_eq!(
        declared_stack_dep("rustls = { version = \"0.23\" }"),
        Some("rustls")
    );
    assert_eq!(
        declared_stack_dep("tokio-rustls  = { version = \"0.26\" }"),
        Some("tokio-rustls")
    );
    assert_eq!(
        declared_stack_dep("[dependencies.reqwest]"),
        Some("reqwest")
    );
    assert_eq!(declared_stack_dep("# rustls = \"0.23\""), None);
    assert_eq!(declared_stack_dep("rustls-pki-types = \"1\""), None);
}
