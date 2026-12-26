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

fn run(args: &[&std::ffi::OsStr], env: &[(&str, &str)]) -> std::process::Output {
    Command::new(bin())
        .args(args)
        .envs(env.iter().copied())
        .output()
        .expect("spawn transmux")
}

fn os(text: &str) -> &std::ffi::OsStr {
    std::ffi::OsStr::new(text)
}

fn clear_source() -> std::path::PathBuf {
    test_fixtures::path("mp4/progressive/av-prog.mp4")
}

fn reference_frames() -> Vec<String> {
    video_framemd5(&clear_source(), None)
}

#[test]
fn encrypt_cenc_with_a_key_from_the_environment_decrypts_everywhere() {
    if !have("ffmpeg") {
        eprintln!("skipped: ffmpeg is not on PATH");
        return;
    }
    let scratch = test_fixtures::process::scratch_dir("cli-cenc-encrypt");
    let out = scratch.path().join("enc.cmaf");
    let spec = format!("{KID}:{KEY}");
    let run_out = run(
        &[
            clear_source().as_os_str(),
            os("-o"),
            out.as_os_str(),
            os("--encrypt"),
            os("cenc"),
            os("--key-env"),
            os("TRANSMUX_TEST_KEY"),
        ],
        &[("TRANSMUX_TEST_KEY", &spec)],
    );
    assert!(
        run_out.status.success(),
        "{}",
        String::from_utf8_lossy(&run_out.stderr)
    );
    let bytes = std::fs::read(&out).expect("read the output");
    assert!(
        bytes.windows(4).any(|w| w == b"tenc"),
        "the output carries no tenc"
    );
    assert_eq!(video_framemd5(&out, Some(KEY)), reference_frames());
    let encrypted = video_framemd5(&out, None);
    assert_ne!(encrypted, reference_frames(), "the output is not encrypted");
}

#[test]
fn encrypt_cbcs_with_a_key_file_round_trips_through_our_decrypt() {
    if !have("ffmpeg") {
        eprintln!("skipped: ffmpeg is not on PATH");
        return;
    }
    let scratch = test_fixtures::process::scratch_dir("cli-cbcs-encrypt");
    let keys = scratch.path().join("keys.txt");
    std::fs::write(&keys, format!("# one key\n\n{KID}:{KEY}\n")).expect("write keys");
    let enc = scratch.path().join("enc.cmaf");
    let first = run(
        &[
            clear_source().as_os_str(),
            os("-o"),
            enc.as_os_str(),
            os("--encrypt"),
            os("cbcs"),
            os("--key-file"),
            keys.as_os_str(),
        ],
        &[],
    );
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let clear = scratch.path().join("clear.mp4");
    let second = run(
        &[
            enc.as_os_str(),
            os("-o"),
            clear.as_os_str(),
            os("--decrypt"),
            os("--key-file"),
            keys.as_os_str(),
        ],
        &[],
    );
    assert!(
        second.status.success(),
        "{}",
        String::from_utf8_lossy(&second.stderr)
    );
    assert_eq!(video_framemd5(&clear, None), reference_frames());
    if have("mp4decrypt") {
        let other = scratch.path().join("bento.mp4");
        let status = Command::new("mp4decrypt")
            .args(["--key", &format!("{KID}:{KEY}")])
            .arg(&enc)
            .arg(&other)
            .status()
            .expect("spawn mp4decrypt");
        assert!(status.success());
        assert_eq!(video_framemd5(&other, None), reference_frames());
    } else {
        eprintln!("skipped the Bento4 check: mp4decrypt is not on PATH");
    }
}

#[test]
fn encrypt_refuses_an_output_without_carriage_and_never_prints_the_key() {
    let scratch = test_fixtures::process::scratch_dir("cli-cenc-refuse");
    let spec = format!("{KID}:{KEY}");
    for name in ["o.ts", "o.mp4", "o.mkv"] {
        let out = scratch.path().join(name);
        let run_out = run(
            &[
                clear_source().as_os_str(),
                os("-o"),
                out.as_os_str(),
                os("--encrypt"),
                os("cenc"),
                os("--key"),
                os(&spec),
            ],
            &[],
        );
        assert!(!run_out.status.success(), "{name} was accepted");
        let stderr = String::from_utf8_lossy(&run_out.stderr);
        assert!(stderr.contains("--encrypt cannot write"), "{stderr}");
        assert!(!stderr.contains(KEY), "{stderr}");
        assert!(!out.exists(), "{name} was written");
    }
}

#[test]
fn key_sources_that_fail_name_the_source_and_never_the_key() {
    let scratch = test_fixtures::process::scratch_dir("cli-key-sources");
    let out = scratch.path().join("o.cmaf");
    let missing = run(
        &[
            clear_source().as_os_str(),
            os("-o"),
            out.as_os_str(),
            os("--encrypt"),
            os("cenc"),
            os("--key-env"),
            os("TRANSMUX_NO_SUCH_VARIABLE"),
        ],
        &[],
    );
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("TRANSMUX_NO_SUCH_VARIABLE"));
    let bad = run(
        &[
            clear_source().as_os_str(),
            os("-o"),
            out.as_os_str(),
            os("--encrypt"),
            os("cenc"),
            os("--key-env"),
            os("TRANSMUX_TEST_KEY"),
        ],
        &[("TRANSMUX_TEST_KEY", &format!("{KID}:{KEY}zz"))],
    );
    assert!(!bad.status.success());
    assert!(!String::from_utf8_lossy(&bad.stderr).contains(KEY));
}
