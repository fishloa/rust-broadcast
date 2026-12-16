use std::process::Command;
use std::time::Duration;

#[path = "../../../fuzz/support/rtmp_post_hs.rs"]
mod post_handshake;

use crate::support;

#[test]
fn post_handshake_seed_reaches_publish_state() {
    let scratch = test_fixtures::scratch::scratch_dir("rtmp-post-hs-seed");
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

    let directory = scratch.path().join("sec_rtmp_server_post_hs");
    let seed_path = directory.join("scenario_mode0");
    let seed_path = if seed_path.is_file() {
        seed_path
    } else {
        directory.join("scenario_mode1")
    };
    let seed = std::fs::read(&seed_path).expect("generated RTMP seed");
    let events = post_handshake::drive(&seed, support::server_config());
    assert!(
        events.iter().any(|event| matches!(
            event,
            rtmp_runtime::server::ServerEvent::Publish { stream_key, .. }
                if stream_key == "testkey"
        )),
        "the generated seed must publish the capture's stream key"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, rtmp_runtime::server::ServerEvent::Media { .. })),
        "the generated seed must drive the capture's media, not just the scripted publish"
    );
}
