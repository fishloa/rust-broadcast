#![no_main]

use broadcast_core::stage::Instant;
use std::sync::OnceLock;

use libfuzzer_sys::fuzz_target;
use smooth_runtime::{Action, FetchFailure, SmoothClient, SmoothClientConfig};
use url::Url;

#[path = "../support/isobmff_limits.rs"]
mod isobmff_limits;

const STEP_BUDGET: usize = 2_000;
const MODE_ARBITRARY_MANIFEST: u8 = 0b001;
const MODE_LIVE: u8 = 0b010;
const BODY_SHIFT: u32 = 2;
const BODY_MODES: u8 = 4;
const MANIFEST_PATH: &str = "smooth/av/Manifest";
const VIDEO_PATH: &str = "smooth/av/QualityLevels(64528)/Fragments(video=0)";
const AUDIO_PATH: &str = "smooth/av/QualityLevels(98429)/Fragments(audio=0)";
const LIVE_ATTRS: &str = "Duration=\"30415941\" IsLive=\"TRUE\" DVRWindowLength=\"20000000\"";
const STATIC_ATTRS: &str = "Duration=\"30415941\"";

struct Corpus {
    manifest: String,
    video: Vec<u8>,
    audio: Vec<u8>,
}

fn corpus() -> &'static Corpus {
    static CORPUS: OnceLock<Corpus> = OnceLock::new();
    CORPUS.get_or_init(|| Corpus {
        manifest: String::from_utf8(test_fixtures::read(MANIFEST_PATH)).unwrap_or_default(),
        video: test_fixtures::read(VIDEO_PATH),
        audio: test_fixtures::read(AUDIO_PATH),
    })
}

fuzz_target!(|data: &[u8]| {
    let corpus = corpus();
    let Some((&mode, rest)) = data.split_first() else {
        return;
    };
    let (manifest, noise) = if mode & MODE_ARBITRARY_MANIFEST != 0 {
        let cut = rest.len() / 2;
        (rest[..cut].to_vec(), &rest[cut..])
    } else if mode & MODE_LIVE != 0 {
        (
            corpus
                .manifest
                .replace(STATIC_ATTRS, LIVE_ATTRS)
                .into_bytes(),
            rest,
        )
    } else {
        (corpus.manifest.as_bytes().to_vec(), rest)
    };
    let Ok(url) = Url::parse("http://origin.test/Manifest") else {
        return;
    };
    let mut client = SmoothClient::new(
        SmoothClientConfig::new(
            "http://localhost/Manifest",
            isobmff_limits::base(),
            smooth_runtime::SmoothTuning::for_profile(broadcast_core::Profile::Headend)
                .with_manifest(
                    broadcast_smooth::SmoothLimits::for_profile(broadcast_core::Profile::Headend)
                        .with_xml(
                            broadcast_common::xml_chars::XmlLimits::for_profile(
                                broadcast_core::Profile::Headend,
                            )
                            .with_max_bytes(4 << 20)
                            .with_max_depth(32)
                            .with_max_elements(100_000)
                            .with_max_attribute_bytes(128 * 1024)
                            .with_max_attributes(256),
                        )
                        .with_max_chunk_run(100_000)
                        .with_max_codec_private_data_hex_len(65_536),
                )
                .with_live_join_fragments(2)
                .with_max_fragment_failures(5)
                .with_max_manifest_failures(5)
                .with_max_refresh_misses(5)
                .with_max_held_bytes(32 << 20)
                .with_max_fragment_bytes(16 << 20)
                .with_max_plan_len(10_000)
                .with_max_streams(32)
                .with_max_chunks(800_000)
                .with_refresh_min(core::time::Duration::from_millis(500))
                .with_refresh_max(core::time::Duration::from_secs(5))
                .with_max_queued_output_bytes(core::num::NonZeroUsize::MAX),
        )
        .with_manifest_url(url),
    );
    let mut now = 0u64;
    for _ in 0..STEP_BUDGET {
        while let Some(action) = client.poll(Instant::from_micros(now)) {
            match action {
                Action::FetchManifest { id, .. } => {
                    client.on_manifest(id, &manifest, Instant::from_micros(now))
                }
                Action::FetchFragment { id, stream, .. } => {
                    let base = if stream.get() == 0 {
                        &corpus.video
                    } else {
                        &corpus.audio
                    };
                    match (mode >> BODY_SHIFT) % BODY_MODES {
                        0 => client.on_fragment(id, base, Instant::from_micros(now)),
                        1 => client.on_fragment(id, noise, Instant::from_micros(now)),
                        2 => client.on_failure(
                            id,
                            FetchFailure {
                                status: Some(http::StatusCode::NOT_FOUND),
                                ..FetchFailure::default()
                            },
                            Instant::from_micros(now),
                        ),
                        _ => {
                            let keep = noise.first().map_or(0, |&b| usize::from(b)).min(base.len());
                            client.on_fragment(id, &base[..keep], Instant::from_micros(now));
                        }
                    }
                }
                _ => {}
            }
        }
        while client.next_output().is_some() {}
        if client.is_fatal() || client.is_ended() {
            return;
        }
        match client
            .next_deadline()
            .map(broadcast_core::stage::Instant::as_micros)
        {
            Some(t) => now = now.max(t),
            None => return,
        }
    }
});
