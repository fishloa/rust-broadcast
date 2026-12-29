//! Lexical tripwire: one rustls crypto provider, built in one place.
//!
//! `rtsp_runtime::tls_provider::crypto_provider` is the only constructor of a `CryptoProvider`.
//! The process-default builders (`ClientConfig::builder()`, `ServerConfig::builder()`,
//! `WebPkiServerVerifier::builder(`, `WebPkiClientVerifier::builder(`) take the process default,
//! which panics whenever more than one provider is linked, and rustls 0.23.49 deprecates them with
//! `rustls::crypto::ring::default_provider`. All of it is banned in every Rust file of a crate
//! that depends on the rustls stack, tests and examples included. A tripwire is lexical, not a
//! proof: a call split across lines, or reached through a wrapper, can evade it.
//!
//! The provider's signature-algorithm table is a copy of rustls' own private one; a test compares
//! it with the source of the rustls version in the lock, so an update that changes it fails here.

use workspace_guards::scan::blank_comments_and_strings;
use workspace_guards::{crate_dir, rs_files, workspace_root};

pub struct Crate {
    pub name: &'static str,
}

const BANNED: [&str; 6] = [
    "ClientConfig::builder()",
    "ServerConfig::builder()",
    "WebPkiServerVerifier::builder(",
    "WebPkiClientVerifier::builder(",
    "ring::default_provider",
    "aws_lc_rs::default_provider",
];

const PROVIDER_HOME: &str = "rtsp-runtime/src/tls_provider.rs";

const PROVIDER_LITERAL: &str = "CryptoProvider {";

const SIG_ALGS_ITEM: &str = "static SUPPORTED_SIG_ALGS";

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
            if line.contains(PROVIDER_LITERAL) && path != PROVIDER_HOME {
                hits.push(format!(
                    "{path}:{}: a `CryptoProvider` is built only in {PROVIDER_HOME}",
                    no + 1
                ));
            }
        }
    }
    hits
}

fn sig_algs_item(text: &str) -> String {
    let code = blank_comments_and_strings(text);
    let from = code.find(SIG_ALGS_ITEM).expect("a SUPPORTED_SIG_ALGS item");
    let item = &code[from..];
    let to = item.find("\n};").expect("the end of the item");
    item[..to].split_whitespace().collect()
}

fn rustls_source_dir() -> std::path::PathBuf {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
    let out = std::process::Command::new(cargo)
        .args(["metadata", "--format-version", "1", "--locked", "--offline"])
        .arg("--manifest-path")
        .arg(workspace_root().join("Cargo.toml"))
        .output()
        .expect("run cargo metadata");
    assert!(
        out.status.success(),
        "cargo metadata failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let meta: serde_json::Value = serde_json::from_slice(&out.stdout).expect("cargo metadata");
    let manifest = meta["packages"]
        .as_array()
        .expect("packages")
        .iter()
        .filter(|p| {
            p["name"] == "rustls"
                && p["version"]
                    .as_str()
                    .is_some_and(|v| v.starts_with("0.23."))
        })
        .max_by_key(|p| {
            p["version"]
                .as_str()
                .and_then(|v| v.rsplit('.').next())
                .and_then(|patch| patch.parse::<u32>().ok())
        })
        .and_then(|p| p["manifest_path"].as_str())
        .expect("a rustls 0.23 package in the lock");
    std::path::Path::new(manifest)
        .parent()
        .expect("manifest dir")
        .to_path_buf()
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
fn signature_algorithms_match_the_rustls_ring_provider() {
    let rustls = std::fs::read_to_string(rustls_source_dir().join("src/crypto/ring/mod.rs"))
        .expect("the rustls ring provider source");
    let ours = std::fs::read_to_string(workspace_root().join(PROVIDER_HOME))
        .expect("the provider home");
    assert_eq!(
        sig_algs_item(&ours),
        sig_algs_item(&rustls),
        "rustls changed its signature algorithms: update {PROVIDER_HOME}"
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
        "fn a() {\n    let c = rustls::ClientConfig::builder().with_no_client_auth();\n    let s = rustls::ServerConfig::builder_with_provider(p()).with_no_client_auth();\n    let t = rustls::ServerConfig::builder();\n    let p = rustls::crypto::ring::default_provider();\n    let v = WebPkiClientVerifier::builder(roots);\n}\n"
            .to_string(),
    )];
    let hits = problems_in(&files).join("\n");
    assert!(hits.contains("tests/a.rs:2"), "{hits}");
    assert!(!hits.contains("tests/a.rs:3"), "{hits}");
    assert!(hits.contains("tests/a.rs:4"), "{hits}");
    assert!(hits.contains("tests/a.rs:5"), "{hits}");
    assert!(hits.contains("tests/a.rs:6"), "{hits}");
}

#[test]
fn detector_allows_a_provider_literal_only_in_its_home() {
    let literal = "fn p() { CryptoProvider { cipher_suites: v() } }\n".to_string();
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
fn sig_algs_item_ignores_whitespace_and_comments_and_sees_a_changed_entry() {
    let a = "static SUPPORTED_SIG_ALGS: T = T {\n    all: &[x::A, // note\n        x::B]\n};\n";
    let b = "static SUPPORTED_SIG_ALGS: T = T {\n all: &[x::A, x::B] \n};\n";
    let c = "static SUPPORTED_SIG_ALGS: T = T {\n all: &[x::A, x::C] \n};\n";
    assert_eq!(sig_algs_item(a), sig_algs_item(b));
    assert_ne!(sig_algs_item(b), sig_algs_item(c));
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
