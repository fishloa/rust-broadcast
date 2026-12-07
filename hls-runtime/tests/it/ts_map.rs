//! R10-8 (issue #4710): an `EXT-X-MAP` on MPEG-TS segments is the PAT and PMT
//! packets that precede each segment (RFC 8216bis section 3.1.1); the client
//! feeds them to the TS demuxer ahead of the first segment that uses them.

use broadcast_hls::MediaSequence;
use hls_runtime::client::{Action, HlsClient, HlsClientConfig, Output, ResourceId};
use url::Url;

const TS_PACKET_LEN: usize = 188;
const PSI_PACKETS: usize = 2;

fn client() -> HlsClient {
    let mut client = HlsClient::new(
        HlsClientConfig::new(
            Url::parse("http://origin/v/media.m3u8").expect("URL"),
            test_harness::collect::ts_limits(),
            crate::client_bounds::limits(),
            crate::client_bounds::bounds(),
            test_harness::isobmff_limits(),
        )
        .with_max_queued_output_bytes(core::num::NonZeroUsize::MAX),
    );
    while client.poll().is_some() {}
    client
}

fn ts(name: &str) -> Vec<u8> {
    std::fs::read(test_fixtures::path(&format!("hls/ts-hls/{name}"))).unwrap()
}

fn samples_of(client: &mut HlsClient) -> usize {
    std::iter::from_fn(|| client.next_output())
        .map(|o| match o {
            Output::Samples { samples, .. } => samples.len(),
            _ => 0,
        })
        .sum()
}

#[test]
fn a_ts_map_supplies_the_pat_and_pmt_the_segments_lack() {
    let whole = ts("index0.ts");
    let split = PSI_PACKETS * TS_PACKET_LEN;
    let (map, body) = whole.split_at(split);

    let mut reference = client();
    reference
        .on_playlist(
            b"#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:0\n\
              #EXTINF:2.0,\ns0.ts\n#EXT-X-ENDLIST\n",
        )
        .expect("reference playlist");
    while reference.poll().is_some() {}
    reference
        .on_resource(
            ResourceId::Segment {
                msn: MediaSequence::new(0),
            },
            &whole,
        )
        .expect("reference segment");
    let expected = samples_of(&mut reference);
    assert!(expected > 0);

    let mut client = client();
    client
        .on_playlist(
            b"#EXTM3U\n#EXT-X-VERSION:6\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:0\n\
              #EXT-X-MAP:URI=\"psi.ts\"\n#EXTINF:2.0,\ns0.ts\n#EXT-X-ENDLIST\n",
        )
        .expect("mapped playlist");
    let asked: Vec<_> = std::iter::from_fn(|| client.poll()).collect();
    assert!(
        asked
            .iter()
            .any(|a| matches!(a, Action::FetchResource { id, .. } if *id == ResourceId::Init)),
        "the map is fetched"
    );
    client
        .on_resource(
            ResourceId::Segment {
                msn: MediaSequence::new(0),
            },
            body,
        )
        .expect("the segment waits for its map");
    assert_eq!(
        samples_of(&mut client),
        0,
        "nothing without the PAT and PMT"
    );
    client
        .on_resource(ResourceId::Init, map)
        .expect("a TS map is an initialization section");
    assert_eq!(samples_of(&mut client), expected);
}
