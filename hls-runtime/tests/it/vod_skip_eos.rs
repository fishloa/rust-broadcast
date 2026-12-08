//! A skipped fMP4 segment of an on-demand playlist must not keep the stream open.

use hls_runtime::client::{HlsClient, HlsClientConfig, Output, ResourceId, SkipReason};
use url::Url;

const URL: &str = "http://origin.example/vod/index.m3u8";
const PLAYLIST: &str = "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:1\n\
#EXT-X-MEDIA-SEQUENCE:0\n#EXT-X-PLAYLIST-TYPE:VOD\n#EXT-X-MAP:URI=\"init.mp4\"\n\
#EXTINF:1.000000,\nindex0.m4s\n#EXTINF:1.000000,\nindex1.m4s\n\
#EXTINF:1.000000,\nindex2.m4s\n#EXT-X-ENDLIST\n";

fn seg(n: u64) -> ResourceId {
    ResourceId::Segment {
        msn: broadcast_hls::MediaSequence::new(n),
    }
}

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(test_fixtures::path(&format!("hls/cmaf-fmp4/{name}"))).unwrap()
}

fn client() -> HlsClient {
    HlsClient::new(
        HlsClientConfig::new(
            Url::parse(URL).expect("URL"),
            test_harness::collect::ts_limits(),
            test_harness::limits::hls(),
            crate::client_bounds::bounds().with_max_segment_failures(1),
            test_harness::isobmff_limits(),
        )
        .with_max_queued_output_bytes(core::num::NonZeroUsize::MAX),
    )
}

fn outputs(client: &mut HlsClient) -> Vec<Output> {
    std::iter::from_fn(|| client.next_output()).collect()
}

fn run(skipped: u64) -> Vec<Output> {
    let mut client = client();
    while client.poll().is_some() {}
    client.on_playlist(PLAYLIST.as_bytes()).unwrap();
    while client.poll().is_some() {}
    let id = seg(skipped);
    client
        .skip_resource_due_to(id, SkipReason::NotFound)
        .unwrap();
    let skip_outs = outputs(&mut client);
    assert!(
        skip_outs.iter().any(|o| matches!(o, Output::Damage(_))),
        "{skip_outs:?}"
    );
    client
        .on_resource(ResourceId::Init, &fixture("init.mp4"))
        .unwrap();
    for n in 0..3 {
        if n == skipped {
            continue;
        }
        client
            .on_resource(seg(n), &fixture(&format!("index{n}.m4s")))
            .unwrap();
    }
    while client.poll().is_some() {}
    outputs(&mut client)
}

#[test]
fn a_skipped_middle_fmp4_segment_still_ends_the_vod() {
    let outs = run(1);
    assert!(
        outs.iter().any(|o| matches!(o, Output::Samples { .. })),
        "the other segments are delivered: {outs:?}"
    );
    assert!(
        outs.iter().any(|o| matches!(o, Output::EndOfStream)),
        "a VOD whose middle segment was skipped still ends: {outs:?}"
    );
}

#[test]
fn a_skipped_last_fmp4_segment_still_ends_the_vod() {
    let outs = run(2);
    assert!(
        outs.iter().any(|o| matches!(o, Output::Samples { .. })),
        "the other segments are delivered: {outs:?}"
    );
    assert!(
        outs.iter().any(|o| matches!(o, Output::EndOfStream)),
        "a VOD whose last segment was skipped still ends: {outs:?}"
    );
}
