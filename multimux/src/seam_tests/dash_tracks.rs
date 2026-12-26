//! The DASH of a program with audio and video, through the whole server
//! (issue #5276): every `Representation` holds the one track it describes, in
//! closed and in in-progress segments, states a rate its segments have, and our
//! own client plays it. The HLS of the same route keeps its multiplexed
//! segments.
//!
//! `dash_av_dashjs.rs` plays the same routes in dash.js.

use std::time::Duration;

use broadcast_core::ParseWith;
use broadcast_dash::Mpd;
use test_fixtures::process::{output_bounded, scratch_dir, tool, tool_available};
use test_harness::collect::{CollectMode, Collected, media_from_mp4};

use crate::support::listener::bind_tcp;

const DEADLINE: Duration = Duration::from_secs(60);
const TWO_TONES: &str = "ts/h264-two-aac-tones.ts";

struct Origin {
    base: String,
    client: reqwest::Client,
    server: tokio::task::JoinHandle<crate::Result<()>>,
}

impl Origin {
    fn start(fixture: &str, outputs: &[&str]) -> Self {
        let (bind, listener) = bind_tcp();
        let config = serde_json::json!({
            "bind": bind.to_string(),
            "target_duration_secs": 1,
            "part_target_ms": 250,
            "routes": [
                {"name": "cam", "outputs": outputs,
                 "input": {"type": "file", "path": test_fixtures::path(fixture)}},
                {"name": "pulled", "outputs": ["llhls"],
                 "input": {"type": "dash_pull", "url": format!("http://{bind}/cam/manifest.mpd")}},
            ],
        });
        let config = serde_json::from_value(config).expect("config");
        let request = crate::ServeRequest::new(config).with_prebound_media(listener);
        Self {
            base: format!("http://{bind}"),
            client: crate::support::http::client(),
            server: tokio::spawn(crate::Server::new(request).serve()),
        }
    }

    async fn get(&self, path: &str) -> Option<Vec<u8>> {
        let response = self.client.get(format!("{}/{path}", self.base));
        let response = response.send().await.ok()?;
        if !response.status().is_success() {
            return None;
        }
        Some(response.bytes().await.ok()?.to_vec())
    }

    async fn text_with(&self, path: &str, wanted: impl Fn(&str) -> bool) -> String {
        let deadline = tokio::time::Instant::now() + DEADLINE;
        loop {
            let text = self.get(path).await.unwrap_or_default();
            let text = String::from_utf8(text).expect("text");
            if wanted(&text) {
                return text;
            }
            assert!(tokio::time::Instant::now() < deadline, "{path}: {text}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// The segment numbers the HLS playlist of the route lists.
    async fn closed_segments(&self, at_least: usize) -> Vec<u64> {
        let numbers = |text: &str| -> Vec<u64> {
            text.lines()
                .filter(|line| line.starts_with("seg-"))
                .filter_map(|line| line.strip_suffix(".m4s")?.rsplit('-').next()?.parse().ok())
                .collect()
        };
        let playlist = self
            .text_with("cam/media.m3u8", |text| numbers(text).len() >= at_least)
            .await;
        numbers(&playlist)
    }
}

impl Drop for Origin {
    fn drop(&mut self) {
        self.server.abort();
    }
}

struct Described {
    content_type: String,
    id: String,
    bandwidth: u64,
    init: String,
    media: String,
}

impl Described {
    fn init_path(&self) -> String {
        format!("cam/{}", self.init.replace("$RepresentationID$", &self.id))
    }

    fn media_path(&self, number: u64) -> String {
        let media = self.media.replace("$RepresentationID$", &self.id);
        format!("cam/{}", media.replace("$Number$", &number.to_string()))
    }
}

fn described(mpd: &str) -> Vec<Described> {
    let mpd = Mpd::parse_with(mpd.as_bytes(), &test_harness::limits::dash()).expect("MPD");
    mpd.periods[0]
        .adaptation_sets
        .iter()
        .map(|set| {
            assert_eq!(set.representations.len(), 1, "one track, one choice");
            let representation = &set.representations[0];
            let template = representation.segment.template.as_ref().expect("template");
            Described {
                content_type: set.content_type.clone().expect("contentType"),
                id: representation.id.clone(),
                bandwidth: representation.bandwidth,
                init: template.initialization.clone().expect("initialization"),
                media: template.media.clone().expect("media"),
            }
        })
        .collect()
}

fn bits_per_second(segment: &[u8], demuxed: &Collected) -> u64 {
    let track = &demuxed.tracks[0];
    let ticks: u64 = track
        .samples
        .iter()
        .filter_map(|sample| sample.timing?.duration())
        .map(u64::from)
        .sum();
    segment.len() as u64 * 8 * u64::from(track.spec.timescale.get()) / ticks
}

fn demuxed(bytes: &[u8]) -> Collected {
    media_from_mp4(bytes, CollectMode::Seekable).expect("fMP4")
}

fn assert_decodes(name: &str, bytes: &[u8], kind: &str) {
    if !tool_available("ffmpeg", "-version") {
        eprintln!("SKIP decoding {name}: no ffmpeg");
        return;
    }
    let dir = scratch_dir("dash-tracks");
    let file = dir.join("track.mp4");
    std::fs::write(&file, bytes).expect("write");
    let mut command = std::process::Command::new(tool("ffmpeg"));
    command.args(["-v", "error", "-xerror", "-i"]);
    command.arg(&file).args(["-map", "0", "-f", "null", "-"]);
    let output = output_bounded(&mut command, DEADLINE).expect("ffmpeg");
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success() && errors.is_empty(),
        "{name} ({kind}): {errors}"
    );
}

async fn every_representation_is_one_track(fixture: &str, kinds: &[&str]) {
    let origin = Origin::start(fixture, &["llhls", "dash", "ll_dash"]);
    let numbers = origin.closed_segments(3).await;
    for manifest in ["cam/manifest.mpd", "cam/manifest-ll.mpd"] {
        let mpd = origin.text_with(manifest, |t| t.contains("<Period")).await;
        let tracks = described(&mpd);
        let listed: Vec<&str> = tracks.iter().map(|t| t.content_type.as_str()).collect();
        assert_eq!(listed, kinds, "{mpd}");
        for track in &tracks {
            let init = origin.get(&track.init_path()).await.expect("init");
            let mut whole = init.clone();
            let mut peak = 0;
            for number in &numbers {
                let name = track.media_path(*number);
                let segment = origin.get(&name).await.expect("segment");
                let one = demuxed(&[init.clone(), segment.clone()].concat());
                assert_eq!(one.tracks.len(), 1, "{name}");
                assert_eq!(
                    one.tracks[0].spec.config.is_audio(),
                    track.content_type == "audio"
                );
                assert!(!one.tracks[0].samples.is_empty(), "{name}");
                peak = peak.max(bits_per_second(&segment, &one));
                whole.extend(segment);
            }
            assert_decodes(&track.id, &whole, &track.content_type);
            assert!(
                track.bandwidth >= peak * 9 / 10 && track.bandwidth <= peak * 2,
                "{} states {} for segments of {peak} bit/s",
                track.content_type,
                track.bandwidth
            );
            let next = numbers.last().expect("a segment") + 2;
            let open = origin.get(&track.media_path(next)).await.expect("open");
            let open = demuxed(&[init, open].concat());
            assert_eq!(open.tracks.len(), 1);
            assert!(!open.tracks[0].samples.is_empty(), "in-progress segment");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn audio_and_video() {
    every_representation_is_one_track("ts/h264-aac-40s.ts", &["video", "audio"]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn video_and_two_audio_tracks() {
    every_representation_is_one_track(TWO_TONES, &["video", "audio", "audio"]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn audio_only() {
    every_representation_is_one_track("ts/aac-only-tone.ts", &["audio"]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn video_only() {
    every_representation_is_one_track("ts/h264-only-testsrc.ts", &["video"]).await;
}

/// The two audio tracks are two languages, not two rates of one.
#[tokio::test(flavor = "multi_thread")]
async fn hls_keeps_its_segments_and_our_client_gets_the_sound() {
    let origin = Origin::start(TWO_TONES, &["llhls", "dash"]);
    let numbers = origin.closed_segments(2).await;
    let playlist = origin
        .text_with("cam/media.m3u8", |t| t.contains("#EXT-X-MAP"))
        .await;
    let map = playlist.split("#EXT-X-MAP:URI=\"").nth(1).expect("map");
    let map = map.split('"').next().expect("uri");
    let mut whole = origin.get(&format!("cam/{map}")).await.expect("init");
    let segment = format!("cam/seg-1-{}.m4s", numbers[0]);
    whole.extend(origin.get(&segment).await.expect("segment"));
    assert_eq!(
        demuxed(&whole).tracks.len(),
        3,
        "HLS has all in one segment"
    );

    let mpd = origin
        .text_with("cam/manifest.mpd", |t| t.contains("<Period"))
        .await;
    assert!(
        mpd.contains("lang=\"en\"") && mpd.contains("lang=\"fr\""),
        "{mpd}"
    );
    for absent in ["cam/track-99-seg-1-1.m4s", "cam/track-99-init-1.mp4"] {
        assert!(origin.get(absent).await.is_none(), "{absent}");
    }

    let master = origin
        .text_with("pulled/master.m3u8", |t| t.contains("CODECS"))
        .await;
    assert!(
        master.contains("mp4a.40.2") && master.contains("avc1."),
        "{master}"
    );
}
