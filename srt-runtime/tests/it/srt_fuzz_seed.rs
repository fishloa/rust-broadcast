use std::process::Command;
use std::time::Duration;

#[path = "../../../fuzz/support/srt_link.rs"]
mod srt_support;

#[test]
fn generated_srt_seeds_drive_the_shared_link_entry() {
    let scratch = test_fixtures::scratch::scratch_dir("srt-link-seed");
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../fuzz/seed-corpus.py");
    let mut command = Command::new("python3");
    command
        .arg(script)
        .arg("--out")
        .arg(scratch.path())
        .env("SKIP_PRIVATE_FIXTURES", "1");
    let output = test_fixtures::process::output_bounded(&mut command, Duration::from_secs(120))
        .expect("run seed generator");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let directory = scratch.path().join("sec_srt_link");
    for name in ["scenario_fixture_keepalive", "scenario_synthetic_arq"] {
        let seed = std::fs::read(directory.join(name)).expect("generated SRT seed");
        let link = srt_support::drive(&seed).expect("seed completes the handshake");
        if name == "scenario_synthetic_arq" {
            assert!(
                link.ack_point() > 9,
                "the gap must be crossed: ack point {}",
                link.ack_point()
            );
        }
    }
}
