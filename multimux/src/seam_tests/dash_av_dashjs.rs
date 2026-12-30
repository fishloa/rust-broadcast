//! dash.js and Shaka Player play the DASH of a real route with its sound (issue #5276), in
//! headless Chromium. What is asserted is what was decoded: the level and the
//! pitch of the audio that came out, and video frames, not the absence of an
//! error.
//!
//! `multimux/tests/lldash_dashjs.rs` feeds one video track, so it could not see that the MPD of
//! a program with sound describes only its video while the segments carry both:
//! Chromium refuses such a segment. Here a file runs through the whole server.
//!
//! One player runs at a time, each on a route of its own whose file has only
//! just started: a player starved of CPU otherwise outlives the file, the route
//! starts it again in a new Period, the player's choice of language is reset
//! and the measurement hears the first tone.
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
const PLAYER_TIMEOUT_MS: u64 = 60_000;
const HARNESS_TIMEOUT: Duration = Duration::from_secs(120);
/// RMS of the fixtures' sound is about 0.09; silence is 0.
const AUDIBLE: f64 = 0.03;
const FIRST_TONE_HZ: f64 = 440.0;
const SECOND_TONE_HZ: f64 = 1500.0;
const PITCH_TOLERANCE_HZ: f64 = 50.0;
/// Two of the three seconds played, at 25 frames and 40 kbit/s.
const ENOUGH_FRAMES: u32 = 25;
/// Where `check_dash_av.mjs` appends one JSON line as each player's result is
/// in, so a failing player is reported beside the others that did run.
const RESULTS_ENV: &str = "DASH_AV_RESULTS";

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
    waited: Option<f64>,
    tone: Option<bool>,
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

fn play(url: &str, audio_track: Option<usize>, player: Player, results: &str) -> Played {
    let mut command = Command::new("node");
    command
        .arg(assets().join("check_dash_av.mjs"))
        .arg(url)
        .args([PLAY_SECS, &PLAYER_TIMEOUT_MS.to_string()])
        .arg(audio_track.map_or("-".to_string(), |i| i.to_string()))
        .current_dir(assets())
        .env(RESULTS_ENV, results);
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

/// One route of a newly started server, serving `cam` with its media, until
/// dropped.
struct Started {
    bind: std::net::SocketAddr,
    server: tokio::task::JoinHandle<crate::Result<()>>,
}

impl Drop for Started {
    fn drop(&mut self) {
        self.server.abort();
    }
}

async fn start(case: &Case) -> Started {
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
    wait_for_media(&format!("http://{bind}/cam/manifest.mpd")).await;
    Started { bind, server }
}

/// Every player, one at a time, each on a route whose file starts as the
/// player is told the route is ready. Every result is collected before any is
/// asserted, so a failing player is not joined by errors of a server already
/// shut down.
async fn plays(case: Case) {
    if !player_ready() {
        return;
    }
    let mut choices = vec![("manifest.mpd", None), ("manifest-ll.mpd", None)];
    if case.audio_tracks > 1 {
        choices.push(("manifest.mpd", Some(1)));
    }
    let results = test_fixtures::process::scratch_file("dash-av-results", "results.jsonl");
    let mut runs = Vec::new();
    for player in [Player::DashJs, Player::Shaka] {
        for &(manifest, choice) in &choices {
            let route = start(&case).await;
            let url = format!("http://{}/cam/{manifest}", route.bind);
            let results = results.to_string_lossy().into_owned();
            let played = tokio::task::spawn_blocking(move || play(&url, choice, player, &results))
                .await
                .expect("player");
            drop(route);
            runs.push((player, manifest, choice, played));
        }
    }
    let mut failures = Vec::new();
    for (player, manifest, choice, played) in &runs {
        if let Err(why) = decoded(&case, *choice, played) {
            failures.push(format!("{player:?} {manifest} audio {choice:?}: {why}"));
        }
    }
    assert!(
        failures.is_empty(),
        "{} players ran; failures:\n{}",
        runs.len(),
        failures.join("\n")
    );
}

fn decoded(case: &Case, choice: Option<usize>, played: &Played) -> Result<(), String> {
    if !played.errors.is_empty() {
        return Err(format!("errors {:?}", played.errors));
    }
    if played.played < 3.0 {
        return Err(format!("played {} s", played.played));
    }
    if played.video_tracks != u32::from(case.video) {
        return Err(format!("{} video tracks", played.video_tracks));
    }
    if played.audio_tracks != case.audio_tracks {
        return Err(format!("{} audio tracks", played.audio_tracks));
    }
    if case.video {
        if played.video_frames < ENOUGH_FRAMES {
            return Err(format!("{} video frames", played.video_frames));
        }
    } else if played.video_frames != 0 {
        return Err(format!("{} video frames", played.video_frames));
    }
    if case.audio_tracks > 0 {
        // The browser counts from zero again when the player jumps to the live edge; the measured
        // second below is what shows the sound.
        if played.audio_bytes == 0 {
            return Err("no audio decoded".to_string());
        }
        if played.level <= AUDIBLE {
            return Err(format!("level {} is silence", played.level));
        }
        let tone = choice.map_or(FIRST_TONE_HZ, |_| SECOND_TONE_HZ);
        if (played.pitch - tone).abs() >= PITCH_TOLERANCE_HZ {
            return Err(format!("pitch {} Hz, not {tone} Hz", played.pitch));
        }
        if choice.is_some() && played.tone != Some(true) {
            return Err(format!(
                "the audio track chosen never took effect: waited {:?} ms",
                played.waited
            ));
        }
    } else if played.audio_bytes != 0 {
        return Err(format!("{} audio bytes", played.audio_bytes));
    }
    Ok(())
}

/// The segments the first `SegmentTimeline` of `mpd` states.
fn stated_segments(mpd: &str) -> u64 {
    let Some(at) = mpd.find("<SegmentTimeline>") else {
        return 0;
    };
    let timeline = mpd[at..]
        .split("</SegmentTimeline>")
        .next()
        .unwrap_or_default();
    timeline
        .split("<S ")
        .skip(1)
        .map(|entry| {
            let repeat = entry
                .split("r=\"")
                .nth(1)
                .and_then(|rest| rest.split('"').next())
                .and_then(|r| r.parse::<u64>().ok());
            1 + repeat.unwrap_or(0)
        })
        .sum()
}

/// Until the live window has a few segments, so the player joins a stream and
/// not its first second.
async fn wait_for_media(url: &str) {
    const SEGMENTS: u64 = 3;
    let client = crate::support::http::client();
    let ready = async {
        loop {
            let mpd = match client.get(url).send().await {
                Ok(response) => response.text().await.unwrap_or_default(),
                Err(_) => String::new(),
            };
            if stated_segments(&mpd) >= SEGMENTS {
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
