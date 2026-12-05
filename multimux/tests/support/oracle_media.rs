//! Reads served MPEG-TS back through ffprobe and ffmpeg, which share no code with this workspace.

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use test_fixtures::process::output_bounded;

#[doc = "Test-only item."]
pub const TOOL_DEADLINE: Duration = Duration::from_secs(60);
#[doc = "Test-only item."]
pub const VIDEO_TICKS_PER_FRAME_25FPS: i64 = 3600;
#[doc = "Test-only item."]
pub const VIDEO_TIMEBASE_HZ: i64 = 90_000;

#[doc = "Test-only item."]
pub fn codec_of(path: &Path, stream: &str) -> String {
    let out = output_bounded(
        Command::new(test_fixtures::process::tool("ffprobe"))
            .args(["-v", "error", "-select_streams", stream])
            .args(["-show_entries", "stream=codec_name", "-of", "csv=p=0"])
            .arg(path),
        TOOL_DEADLINE,
    )
    .expect("ffprobe codec");
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or_default()
        .trim()
        .to_string()
}

#[doc = "Test-only item."]
pub fn packets(path: &Path, stream: &str) -> Vec<(i64, i64)> {
    let out = output_bounded(
        Command::new(test_fixtures::process::tool("ffprobe"))
            .args(["-v", "error", "-select_streams", stream])
            .args(["-show_entries", "packet=pts,dts", "-of", "csv=p=0"])
            .arg(path),
        TOOL_DEADLINE,
    )
    .expect("ffprobe packets");
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| {
            let (pts, dts) = l.trim_end_matches(',').split_once(',')?;
            Some((pts.parse().ok()?, dts.parse().ok()?))
        })
        .collect()
}

#[doc = "Test-only item."]
pub fn span(packets: &[(i64, i64)]) -> i64 {
    match (packets.first(), packets.last()) {
        (Some(first), Some(last)) => last.1 - first.1,
        _ => 0,
    }
}

#[doc = "Test-only item."]
pub fn assert_decodes_a_keyframe(path: &Path) {
    let decode = output_bounded(
        Command::new(test_fixtures::process::tool("ffmpeg"))
            .args(["-v", "error", "-i"])
            .arg(path)
            .args(["-map", "0:v:0", "-frames:v", "1", "-f", "null", "-"]),
        TOOL_DEADLINE,
    )
    .expect("ffmpeg decode");
    assert!(
        decode.status.success() && decode.stderr.is_empty(),
        "ffmpeg could not decode the served keyframe: {}",
        String::from_utf8_lossy(&decode.stderr)
    );
}

#[doc = "Test-only item."]
pub fn assert_paced_at_25fps(video: &[(i64, i64)]) {
    let deltas: Vec<i64> = video.windows(2).map(|w| w[1].1 - w[0].1).collect();
    let on_pace = deltas
        .iter()
        .filter(|d| (**d - VIDEO_TICKS_PER_FRAME_25FPS).abs() <= VIDEO_TICKS_PER_FRAME_25FPS / 4)
        .count();
    assert!(
        on_pace * 10 >= deltas.len() * 9,
        "video DTS does not advance at 25 fps: {deltas:?}"
    );
}

#[doc = "Test-only item."]
pub async fn fetch_segments(client: &reqwest::Client, base: &str, uris: &[String]) -> Vec<u8> {
    let mut joined = Vec::new();
    for uri in uris {
        let bytes = client
            .get(format!("{base}/{uri}"))
            .send()
            .await
            .expect("GET segment")
            .bytes()
            .await
            .expect("segment body");
        joined.extend_from_slice(&bytes);
    }
    joined
}

#[doc = "Test-only item."]
pub async fn wait_for_segments(
    client: &reqwest::Client,
    playlist_url: &str,
    wanted: usize,
    within: Duration,
) -> Vec<String> {
    tokio::time::timeout(within, async {
        loop {
            if let Ok(response) = client.get(playlist_url).send().await
                && let Ok(body) = response.text().await
            {
                let uris: Vec<String> = body
                    .lines()
                    .filter(|l| l.starts_with("seg-"))
                    .map(str::to_string)
                    .collect();
                if uris.len() >= wanted {
                    return uris;
                }
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("the route never closed enough segments")
}
