use std::process::Command;
use std::time::Duration;

use test_fixtures as fx;
use test_fixtures::process::{output_bounded, scratch_dir};

use crate::support::*;

const DEADLINE: Duration = Duration::from_secs(120);

fn run_cli(args: &[&str], out: &std::path::Path) -> (bool, String) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ts-remux"));
    cmd.args(args).arg("--output").arg(out);
    let result = output_bounded(&mut cmd, DEADLINE).expect("runs");
    (
        result.status.success(),
        String::from_utf8_lossy(&result.stderr).into_owned(),
    )
}

#[test]
fn the_cli_remuxes_two_files_to_a_cbr_multiplex() {
    let dir = scratch_dir("ts-remux-cli");
    let out = dir.join("mux.ts");
    let a = fx::path("ts/gulli-opengop.ts");
    let b = fx::path("ts/france2.ts");
    let (ok, stderr) = run_cli(
        &[
            "--bitrate",
            "38000000",
            "--transport-stream-id",
            "0x42",
            "--input",
            &format!("0={}", a.display()),
            "--input",
            &format!("1={}", b.display()),
            "--select",
            "1:257",
        ],
        &out,
    );
    assert!(ok, "{stderr}");
    let bytes = std::fs::read(&out).expect("output");
    assert_eq!(bytes.len() % 188, 0);
    assert_clean(&bytes, 38_000_000);
    check_pcr(&bytes, 38_000_000);
    let si = read_si(&bytes);
    assert_eq!(si.tsid, 0x42);
    assert_eq!(si.pat.len(), 2);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn the_cli_refuses_a_missing_bitrate_and_a_bad_policy() {
    let dir = scratch_dir("ts-remux-cli-bad");
    let out = dir.join("mux.ts");
    let a = fx::path("ts/gulli-opengop.ts");
    let (ok, stderr) = run_cli(
        &[
            "--transport-stream-id",
            "1",
            "--input",
            &format!("0={}", a.display()),
        ],
        &out,
    );
    assert!(!ok);
    assert!(stderr.contains("--bitrate"), "{stderr}");
    let (ok, stderr) = run_cli(
        &[
            "--bitrate",
            "38000000",
            "--transport-stream-id",
            "1",
            "--input",
            &format!("0={}", a.display()),
            "--overflow",
            "0=sometimes",
        ],
        &out,
    );
    assert!(!ok);
    assert!(stderr.contains("unknown policy"), "{stderr}");
    let _ = std::fs::remove_dir_all(dir);
}
