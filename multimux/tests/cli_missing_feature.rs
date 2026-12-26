//! A build without a feature says which one a configuration needs.

#![cfg(feature = "cli")]

mod cli_common;

use cli_common::{loopback, run_config, stderr_of};
use test_fixtures::process::scratch_dir;

fn refused(feature: &str, routes: &str) {
    let dir = scratch_dir("cli-missing-feature");
    let path = dir.join("routes.json");
    let bind = loopback();
    std::fs::write(&path, format!(r#"{{"bind":"{bind}","routes":{routes}}}"#))
        .expect("write the configuration");
    let output = run_config(&path);
    assert!(!output.status.success());
    let stderr = stderr_of(&output);
    assert!(stderr.contains(&format!("`{feature}` feature")), "{stderr}");
}

#[test]
fn a_whip_input_names_the_whip_feature() {
    if cfg!(feature = "whip") {
        return;
    }
    refused(
        "whip",
        r#"[{"name":"a","input":{"type":"whip","listen":"127.0.0.1:0"}}]"#,
    );
}

#[test]
fn a_whep_output_names_the_whep_feature() {
    if cfg!(feature = "whep") {
        return;
    }
    refused(
        "whep",
        r#"[{"name":"a","input":{"type":"rtsp","url":"rtsp://127.0.0.1:1/x"},"outputs":[{"whep":{"listen":"127.0.0.1:0"}}]}]"#,
    );
}

#[test]
fn an_rtsps_source_names_the_tls_feature() {
    if cfg!(feature = "tls") {
        return;
    }
    refused(
        "tls",
        r#"[{"name":"a","input":{"type":"rtsp","url":"rtsps://127.0.0.1:1/x"}}]"#,
    );
}

#[test]
fn an_rtsps_push_names_the_tls_feature() {
    if cfg!(feature = "tls") {
        return;
    }
    refused(
        "tls",
        r#"[{"name":"a","input":{"type":"rtsp","url":"rtsp://127.0.0.1:1/x"},"outputs":[{"rtsp_push":{"url":"rtsps://127.0.0.1:1/y"}}]}]"#,
    );
}
