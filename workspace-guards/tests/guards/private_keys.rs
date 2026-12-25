//! Guard: no tracked file holds a private key, and no test lets mediamtx write one.
//!
//! mediamtx's MoQ listener writes `auto.key` and `auto.crt` into its working directory when it finds
//! none. Such a pair was committed and shipped in a published crate. So every tracked file is read for
//! a PEM private key header, and every source that writes a mediamtx configuration must turn MoQ off and
//! start the tool in a directory of its own.
//!
//! **This is a lexical tripwire, not a proof.** A key in DER or in an archive evades it.

use std::process::Command;

use workspace_guards::workspace_root;

/// `(tracked file, why it may hold a private key)`.
const ALLOWED: &[(&str, &str)] = &[(
    "fixtures/tls/localhost-key.pem",
    "the self-signed localhost key of the TLS tests, made for them and used nowhere else",
)];

const PEM_LABELS: &[&str] = &["", "RSA ", "EC ", "DSA ", "OPENSSH ", "ENCRYPTED "];
const MEDIAMTX_CONFIG_KEYS: &[&str] = &["rtspAddress:", "rtmpAddress:"];
const MOQ_OFF: &str = "moq: no";
const OWN_DIRECTORY: &str = "current_dir(";
const SELF: &str = "workspace-guards/tests/guards/private_keys.rs";
const REGULAR_FILE_MODE: &str = "100";

fn tracked_files() -> Vec<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(workspace_root())
        .args(["ls-files", "-s", "-z"])
        .output()
        .expect("run git ls-files");
    assert!(output.status.success(), "git ls-files failed");
    let listing = String::from_utf8(output.stdout).expect("UTF-8 paths");
    listing
        .split('\0')
        .filter(|entry| entry.starts_with(REGULAR_FILE_MODE))
        .filter_map(|entry| entry.split_once('\t'))
        .map(|(_, path)| path.to_owned())
        .collect()
}

/// A tracked file that is deleted in the working tree has nothing to read.
fn contents(path: &str) -> Vec<u8> {
    match std::fs::read(workspace_root().join(path)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => panic!("{path}: {error}"),
    }
}

fn holds_private_key(bytes: &[u8]) -> bool {
    let text = String::from_utf8_lossy(bytes);
    PEM_LABELS
        .iter()
        .any(|label| text.contains(&format!("-----BEGIN {label}PRIVATE KEY-----")))
}

fn lets_mediamtx_write_a_key(source: &str) -> bool {
    let configures = MEDIAMTX_CONFIG_KEYS.iter().any(|key| source.contains(key));
    configures && !(source.contains(MOQ_OFF) && source.contains(OWN_DIRECTORY))
}

#[test]
fn no_tracked_file_holds_a_private_key() {
    let files = tracked_files();
    assert!(files.len() > 1000, "the scan saw only {}", files.len());
    let bad: Vec<_> = files
        .iter()
        .filter(|path| !ALLOWED.iter().any(|(allowed, _)| allowed == path))
        .filter(|path| holds_private_key(&contents(path)))
        .collect();
    assert!(
        bad.is_empty(),
        "private keys are tracked, remove them or give a reason in ALLOWED: {bad:?}"
    );
}

#[test]
fn every_allowed_file_still_holds_a_key() {
    let files = tracked_files();
    for (path, _) in ALLOWED {
        assert!(files.iter().any(|file| file == path), "{path}: not tracked");
        assert!(holds_private_key(&contents(path)), "{path}: no key in it");
    }
}

#[test]
fn every_mediamtx_a_test_starts_has_moq_off_and_a_directory_of_its_own() {
    let sources = tracked_files();
    let sources = sources
        .iter()
        .filter(|path| path.ends_with(".rs") && *path != SELF);
    let mut configured = 0;
    let mut bad = Vec::new();
    for path in sources {
        let source = String::from_utf8_lossy(&contents(path)).into_owned();
        configured += usize::from(source.contains(MOQ_OFF));
        if lets_mediamtx_write_a_key(&source) {
            bad.push(path);
        }
    }
    assert!(configured > 1, "the scan saw {configured} configurations");
    assert!(
        bad.is_empty(),
        "mediamtx would write a key where the test runs: {bad:?}"
    );
}

#[test]
fn the_detectors_bite() {
    for label in ["", "RSA ", "EC ", "DSA ", "OPENSSH ", "ENCRYPTED "] {
        let file = format!("x\n-----BEGIN {label}PRIVATE KEY-----\nAA==\n");
        assert!(holds_private_key(file.as_bytes()), "{label}");
    }
    assert!(!holds_private_key(
        b"-----BEGIN CERTIFICATE-----\nAA==\n-----BEGIN PUBLIC KEY-----"
    ));
    assert!(lets_mediamtx_write_a_key("rtspAddress: :1 current_dir(d)"));
    assert!(lets_mediamtx_write_a_key("rtmpAddress: :1 moq: no"));
    assert!(!lets_mediamtx_write_a_key(
        "rtspAddress: :1 moq: no current_dir(d)"
    ));
}
