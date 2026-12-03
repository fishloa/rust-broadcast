//! R10-2 / R10-12 / R10-13 / R10-14 (issue #4710): one segment with an
//! unusable key URI or an overflowing `EXT-X-BYTERANGE` costs only itself;
//! the rest of the playlist is still requested and the stream still ends or
//! reloads.

use broadcast_core::damage::DamagePolicy;
use broadcast_core::range::ByteRange;
use hls_runtime::client::{Action, HlsClient, HlsClientConfig, Output, ResourceId};
use url::Url;

const URL: &str = "http://origin/v/media.m3u8";
const HEAD: &str = "#EXTM3U\n#EXT-X-VERSION:4\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:0\n";
const BAD_KEY: &str = "#EXT-X-KEY:METHOD=AES-128,URI=\"key 2.bin\"\n";
const NO_KEY: &str = "#EXT-X-KEY:METHOD=NONE\n";
const OVERFLOW: &str = "#EXT-X-BYTERANGE:18446744073709551615@18446744073709551615\nbig.ts\n";

fn seg(n: u64) -> ResourceId {
    ResourceId::Segment {
        msn: broadcast_hls::MediaSequence::new(n),
    }
}

fn ts(name: &str) -> Vec<u8> {
    std::fs::read(test_fixtures::path(&format!("hls/ts-hls/{name}"))).unwrap()
}

fn client_with(policy: DamagePolicy) -> HlsClient {
    let mut client = HlsClient::new(
        HlsClientConfig::new(
            Url::parse(URL).expect("URL"),
            core::num::NonZeroUsize::MAX,
            test_harness::collect::ts_limits(),
            crate::client_bounds::limits(),
            crate::client_bounds::bounds(),
            test_harness::isobmff_limits(),
        )
        .with_damage_policy(policy),
    );
    while client.poll().is_some() {}
    client
}

fn policies() -> [DamagePolicy; 2] {
    [
        DamagePolicy::default(),
        DamagePolicy::default().fail_on(broadcast_core::damage::Severity::Degraded),
    ]
}

fn actions(client: &mut HlsClient) -> Vec<Action> {
    std::iter::from_fn(|| client.poll()).collect()
}

fn requested(actions: &[Action]) -> Vec<(ResourceId, Option<ByteRange>)> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::FetchResource {
                id, byte_range, ..
            } => Some((*id, *byte_range)),
            _ => None,
        })
        .collect()
}

fn playlist(middle: &str, endlist: bool) -> String {
    format!(
        "{HEAD}#EXTINF:2.0,\ns0.ts\n{middle}{NO_KEY}#EXTINF:2.0,\ns2.ts\n{}",
        if endlist { "#EXT-X-ENDLIST\n" } else { "" }
    )
}

fn keyed_middle() -> String {
    format!("{BAD_KEY}#EXTINF:2.0,\ns1.ts\n")
}

fn overflowing_middle() -> String {
    format!("#EXTINF:2.0,\n{OVERFLOW}")
}

#[test]
fn a_vod_with_an_unusable_key_uri_still_requests_the_rest_and_ends() {
    for (middle, policy) in [keyed_middle(), overflowing_middle()]
        .into_iter()
        .flat_map(|m| policies().map(move |p| (m.clone(), p)))
    {
        let mut client = client_with(policy);
        let outcome = client.on_playlist(playlist(&middle, true).as_bytes());
        assert!(outcome.is_err(), "the bad segment is reported");
        let asked = requested(&actions(&mut client));
        let ids: Vec<_> = asked.iter().map(|(id, _)| *id).collect();
        assert!(ids.contains(&seg(0)), "{ids:?}");
        let last = ids.iter().max().copied();
        assert!(last > Some(seg(0)), "segments after the bad one: {ids:?}");
        assert_eq!(ids.len(), 2, "the bad segment is not fetched: {ids:?}");
        client.on_resource(seg(0), &ts("index0.ts")).expect("s0");
        client
            .on_resource(last.expect("last"), &ts("index1.ts"))
            .expect("last");
        assert!(
            std::iter::from_fn(|| client.next_output()).any(|o| matches!(o, Output::EndOfStream)),
            "a VOD with a skipped segment still ends"
        );
    }
}

#[test]
fn a_live_playlist_with_an_unusable_segment_still_queues_the_next_reload() {
    for (middle, policy) in [keyed_middle(), overflowing_middle()]
        .into_iter()
        .flat_map(|m| policies().map(move |p| (m.clone(), p)))
    {
        let mut client = client_with(policy);
        let _ = client.on_playlist(playlist(&middle, false).as_bytes());
        let all = actions(&mut client);
        assert!(
            all.iter().any(|a| matches!(a, Action::FetchPlaylist(_))),
            "the next reload is queued: {all:?}"
        );
    }
}

#[test]
fn a_skipped_segment_does_not_advance_the_cursor_of_an_already_requested_one() {
    let mut client = client_with(DamagePolicy::default());
    let ranged = |_n: u8, range: &str| format!("#EXTINF:2.0,\n#EXT-X-BYTERANGE:{range}\ns.ts\n");
    let first = format!("{HEAD}{}{}", ranged(0, "100@0"), ranged(1, "50"));
    client.on_playlist(first.as_bytes()).expect("first");
    let initial = requested(&actions(&mut client));
    assert_eq!(initial[1].1, Some(ByteRange::new(100, 50)));
    let second = format!(
        "{HEAD}{}#EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"k.bin\"\n{}{NO_KEY}{}",
        ranged(0, "100@0"),
        ranged(1, "50"),
        ranged(2, "25")
    );
    let _ = client.on_playlist(second.as_bytes());
    let next = requested(&actions(&mut client));
    assert_eq!(
        next.iter().find(|(id, _)| *id == seg(2)).map(|r| r.1),
        Some(Some(ByteRange::new(150, 25))),
        "{next:?}"
    );
}
