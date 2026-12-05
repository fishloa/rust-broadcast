//! WASM measurement of the Embedded HLS client path (issue #4834).
//!
//! Run with `wasmtime --dir=.` so the committed TS fixture is visible inside
//! the guest. The origin and trunk paths cannot build for this target; see
//! docs/presets/EMBEDDED-MEASUREMENTS.md.

use broadcast_core::Profile;
use broadcast_hls::MediaSequence;
use hls_runtime::client::{HlsClient, HlsClientConfig, Output, ResourceId};
use test_alloc::ProcessPeak;
use url::Url;

#[global_allocator]
static ALLOC: ProcessPeak = ProcessPeak::new();

const BUDGET: usize = 256 << 20;
const FIXTURE: &str = "fixtures/ts/h264-aac-40s.ts";
const PLAYLIST_URL: &str = "http://fixture.invalid/index.m3u8";

fn main() {
    let segment = std::fs::read(FIXTURE).expect("read the committed TS fixture");
    let playlist = format!(
        "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:2\n\
         #EXT-X-MEDIA-SEQUENCE:0\n#EXTINF:2.0,\nseg0.ts\n#EXT-X-ENDLIST\n"
    );
    let config = HlsClientConfig::new(
        Url::parse(PLAYLIST_URL).expect("a test names a URL"),
        std::num::NonZeroUsize::new(1 << 20).expect("non-zero"),
        transmux::TsDemuxLimits::for_profile(Profile::Embedded),
        broadcast_hls::limits::Limits::for_profile(Profile::Embedded),
        hls_runtime::client::ClientBounds::for_profile(Profile::Embedded),
        isobmff::Limits::for_profile(Profile::Embedded),
    );
    let (peak, ()) = ALLOC.peak_during(|| {
        let mut client = HlsClient::new(config);
        client.on_playlist(playlist.as_bytes()).expect("playlist");
        client
            .on_resource(
                ResourceId::Segment {
                    msn: MediaSequence::new(0),
                },
                &segment,
            )
            .expect("segment");
        let mut samples = 0usize;
        while let Some(output) = client.next_output() {
            if let Output::Samples { samples: batch, .. } = output {
                samples += batch.len();
            }
        }
        assert!(samples > 0, "the client delivered no sample");
    });
    println!("EMBEDDED_PEAK wasm32-wasip1-hls-client {peak} bytes");
    assert!(peak < BUDGET, "the WASM client held {peak} live bytes");
}
