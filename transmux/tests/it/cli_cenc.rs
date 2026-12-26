//! The `transmux` binary's content protection: `--decrypt` into every output
//! that carries clear media, checked against the clear files of the same
//! source.

#![cfg(all(feature = "cli", feature = "cenc"))]
use std::path::Path;
use std::process::Command;
use std::time::Duration;
use test_fixtures::process::output_bounded;

const TOOL_DEADLINE: Duration = Duration::from_secs(60);
const KID: &str = "ffeeddccbbaa99887766554433221100";
const KEY: &str = "00112233445566778899aabbccddeeff";

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_transmux")
}

fn have(tool: &str) -> bool {
    Command::new(tool)
        .arg("-version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn video_framemd5(path: &Path, key: Option<&str>) -> Vec<String> {
    let mut command = Command::new(test_fixtures::process::tool("ffmpeg"));
    command.args(["-v", "error"]);
    if let Some(key) = key {
        command.args(["-decryption_key", key]);
    }
    let out = output_bounded(
        command
            .arg("-i")
            .arg(path)
            .args(["-map", "0:v", "-f", "framemd5", "-"]),
        TOOL_DEADLINE,
    )
    .expect("spawn ffmpeg");
    assert!(out.status.success(), "ffmpeg failed on {}", path.display());
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| l.split(',').nth(5).map(|s| s.trim().to_string()))
        .collect()
}

#[test]
fn decrypt_to_progressive_mp4_matches_ffmpeg_decryption() {
    if !have("ffmpeg") {
        eprintln!("skipped: ffmpeg is not on PATH");
        return;
    }
    let scratch = test_fixtures::process::scratch_dir("cli-cenc-decrypt-mp4");
    let input = test_fixtures::path("mp4/cenc-interop/b4-cenc-avc.mp4");
    let out = scratch.path().join("clear.mp4");
    let run = Command::new(bin())
        .arg(&input)
        .arg("-o")
        .arg(&out)
        .args(["--decrypt", "--key", &format!("{KID}:{KEY}")])
        .output()
        .expect("spawn transmux");
    assert!(
        run.status.success(),
        "decrypt to mp4: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    let ours = video_framemd5(&out, None);
    let oracle = video_framemd5(&input, Some(KEY));
    assert!(!oracle.is_empty());
    assert_eq!(ours, oracle);
}
