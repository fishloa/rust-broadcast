//! dash.js and Shaka Player play the DASH of a real route with its sound (issue #5276), in
//! headless Chromium. What is asserted is what was decoded: the level and the
//! pitch of the audio that came out, and video frames, not the absence of an
//! error.
//!
//! `multimux/tests/lldash_dashjs.rs` feeds one video track, so it could not see that the MPD of
//! a program with sound describes only its video while the segments carry both:
//! Chromium refuses such a segment. Here a file runs through the whole server.
//!
//! Skips (printing why) without a launchable Chromium, as `lldash_dashjs.rs` does, and
//! fails instead under `REQUIRE_BROWSER_TESTS=1`.

use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use test_fixtures::process::output_bounded;

use crate::support::listener::bind_tcp;

/// The Shaka Player build the lock file pins (Apache-2.0), run in place of the vendored dash.js.
const SHAKA_SCRIPT: &str = "node_modules/shaka-player/dist/shaka-player.compiled.js";
const PLAY_SECS: &str = "3";
const PLAYER_TIMEOUT_MS: u64 = 40_000;
const HARNESS_TIMEOUT: Duration = Duration::from_secs(90);
/// RMS of the fixtures' sound is about 0.09; silence is 0.
const AUDIBLE: f64 = 0.03;
const FIRST_TONE_HZ: f64 = 440.0;
const SECOND_TONE_HZ: f64 = 1500.0;
const PITCH_TOLERANCE_HZ: f64 = 50.0;
/// Two of the three seconds played, at 25 frames and 40 kbit/s.
const ENOUGH_FRAMES: u32 = 50;
const ENOUGH_AUDIO_BYTES: u64 = 10_000;

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Played {
    played: f64,
    video_frames: u32,
    audio_bytes: u64,
    level: f64,
    pitch: f64,
    audio_tracks: u32,
    video_tracks: u32,
    errors: Vec<String>,
}

fn assets() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/assets"))
}

fn player_ready() -> bool {
    test_fixtures::process::browser::ready("dash_av_dashjs", &assets(), &[SHAKA_SCRIPT])
}

#[derive(Clone, Copy, Debug)]
enum Player {
    DashJs,
    Shaka,
}

fn play(url: &str, audio_track: Option<usize>, player: Player) -> Played {
    let mut command = Command::new("node");
    command
        .arg("check_dash_av.mjs")
        .args([url, PLAY_SECS, &PLAYER_TIMEOUT_MS.to_string()])
        .arg(audio_track.map_or("-".to_string(), |i| i.to_string()))
        .current_dir(assets());
    if let Player::Shaka = player {
        command.arg(assets().join(SHAKA_SCRIPT));
    }
    let output = output_bounded(&mut command, HARNESS_TIMEOUT).expect("node");
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "the harness could not run: {errors}"
    );
    let played: Played = serde_json::from_slice(&output.stdout).expect("one JSON object");
    eprintln!("{player:?} {url}: {played:?}");
    played
}

/// How the route of a test is cut and what it carries.
struct Case {
    fixture: &'static str,
    target_secs: u64,
    video: bool,
    audio_tracks: u32,
}

/// Every player joins the same live route at once, before the file starts over.
async fn plays(case: Case) {
    if !player_ready() {
        return;
    }
    let (bind, listener) = bind_tcp();
    let config = serde_json::json!({
        "bind": bind.to_string(),
        "target_duration_secs": case.target_secs,
        "routes": [{
            "name": "cam",
            "input": {"type": "file", "path": test_fixtures::path(case.fixture)},
            "outputs": ["dash", "ll_dash"],
        }],
    });
    let config = serde_json::from_value(config).expect("config");
    let request = crate::ServeRequest::new(config).with_prebound_media(listener);
    let server = tokio::spawn(crate::Server::new(request).serve());

    let base = format!("http://{bind}/cam");
    wait_for_media(&format!("{base}/manifest.mpd"), case.target_secs).await;
    let mut choices = vec![("manifest.mpd", None), ("manifest-ll.mpd", None)];
    if case.audio_tracks > 1 {
        choices.push(("manifest.mpd", Some(1)));
    }
    let mut players = Vec::new();
    for player in [Player::DashJs, Player::Shaka] {
        for &(manifest, choice) in &choices {
            let url = format!("{base}/{manifest}");
            players.push((
                player,
                choice,
                tokio::task::spawn_blocking(move || play(&url, choice, player)),
            ));
        }
    }
    for (_, choice, handle) in players {
        let played = handle.await.expect("player");
        assert_decoded(&case, choice, &played);
    }
    server.abort();
}

fn assert_decoded(case: &Case, choice: Option<usize>, played: &Played) {
    assert!(played.errors.is_empty(), "{played:?}");
    assert!(played.played >= 3.0, "{played:?}");
    assert_eq!(played.video_tracks, u32::from(case.video), "{played:?}");
    assert_eq!(played.audio_tracks, case.audio_tracks, "{played:?}");
    if case.video {
        assert!(played.video_frames >= ENOUGH_FRAMES, "{played:?}");
    } else {
        assert_eq!(played.video_frames, 0, "{played:?}");
    }
    if case.audio_tracks > 0 {
        assert!(played.audio_bytes >= ENOUGH_AUDIO_BYTES, "{played:?}");
        assert!(played.level > AUDIBLE, "{played:?}");
        let tone = choice.map_or(FIRST_TONE_HZ, |_| SECOND_TONE_HZ);
        assert!(
            (played.pitch - tone).abs() < PITCH_TOLERANCE_HZ,
            "{played:?}"
        );
    } else {
        assert_eq!(played.audio_bytes, 0, "{played:?}");
    }
}

/// Until the live window has a few segments, so the player joins a stream and
/// not its first second.
async fn wait_for_media(url: &str, target_secs: u64) {
    let windows = [3, 4].map(|n| format!("timeShiftBufferDepth=\"PT{}S\"", n * target_secs));
    let client = crate::support::http::client();
    let ready = async {
        loop {
            let mpd = match client.get(url).send().await {
                Ok(response) => response.text().await.unwrap_or_default(),
                Err(_) => String::new(),
            };
            if windows.iter().any(|window| mpd.contains(window)) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    tokio::time::timeout(HARNESS_TIMEOUT, ready)
        .await
        .expect("the route serves media");
}

#[tokio::test(flavor = "multi_thread")]
async fn video_with_sound() {
    plays(Case {
        fixture: "ts/h264-aac-40s.ts",
        target_secs: 4,
        video: true,
        audio_tracks: 1,
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn video_with_two_audio_tracks() {
    plays(Case {
        fixture: "ts/h264-two-aac-tones.ts",
        target_secs: 2,
        video: true,
        audio_tracks: 2,
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn sound_alone() {
    plays(Case {
        fixture: "ts/aac-only-tone.ts",
        target_secs: 2,
        video: false,
        audio_tracks: 1,
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn video_alone() {
    plays(Case {
        fixture: "ts/h264-only-testsrc.ts",
        target_secs: 2,
        video: true,
        audio_tracks: 0,
    })
    .await;
}
