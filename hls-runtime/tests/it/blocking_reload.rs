//! R10-3 / R10-7 (issue #4710): a blocking reload names a part only when the
//! playlist has partial segments, and an unchanged reply is paced.

use hls_runtime::client::{Action, BlockingReload, HlsClient, HlsClientConfig};
use url::Url;

const URL: &str = "http://origin/live/media.m3u8";

fn client() -> HlsClient {
    let mut client = HlsClient::new(
        HlsClientConfig::new(
            Url::parse(URL).expect("URL"),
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

fn plain(can_block: &str) -> String {
    format!(
        "#EXTM3U\n#EXT-X-VERSION:9\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:10\n\
         #EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD={can_block}\n#EXTINF:2.0,\ns10.ts\n"
    )
}

fn with_parts(parts: usize) -> String {
    let mut text = String::from(
        "#EXTM3U\n#EXT-X-VERSION:9\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:10\n\
         #EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=YES,PART-HOLD-BACK=1.5\n\
         #EXT-X-PART-INF:PART-TARGET=0.5\n#EXTINF:2.0,\ns10.ts\n",
    );
    for n in 0..parts {
        text.push_str(&format!("#EXT-X-PART:DURATION=0.5,URI=\"p11.{n}.ts\"\n"));
    }
    text
}

fn queue(client: &mut HlsClient) -> Vec<Action> {
    std::iter::from_fn(|| client.poll()).collect()
}

fn blocking_of(actions: &[Action]) -> Option<BlockingReload> {
    actions.iter().find_map(|a| match a {
        Action::FetchPlaylist(request) => request.blocking,
        _ => None,
    })
}

fn waits(actions: &[Action]) -> usize {
    actions
        .iter()
        .filter(|a| matches!(a, Action::Wait(_)))
        .count()
}

#[test]
fn a_playlist_without_parts_blocks_on_the_media_sequence_alone() {
    let mut client = client();
    let _ = client.on_playlist(plain("YES").as_bytes());
    let blocking = blocking_of(&queue(&mut client)).expect("a blocking reload");
    assert_eq!(blocking.msn.value(), 11);
    assert_eq!(blocking.part, None);
}

#[test]
fn a_playlist_with_parts_blocks_on_the_next_part() {
    let mut client = client();
    let _ = client.on_playlist(with_parts(2).as_bytes());
    let blocking = blocking_of(&queue(&mut client)).expect("a blocking reload");
    assert_eq!(blocking.msn.value(), 11);
    assert_eq!(blocking.part.map(|p| p.value()), Some(2));
}

#[test]
fn a_server_that_does_not_advertise_blocking_reload_is_polled() {
    let mut client = client();
    let _ = client.on_playlist(plain("NO").as_bytes());
    let queued = queue(&mut client);
    assert_eq!(blocking_of(&queued), None);
    assert_eq!(waits(&queued), 1);
}

#[test]
fn an_unchanged_blocking_reply_is_paced_and_an_advancing_one_is_not() {
    let mut client = client();
    let _ = client.on_playlist(with_parts(1).as_bytes());
    assert_eq!(waits(&queue(&mut client)), 0, "the first reply is new");
    let _ = client.on_playlist(with_parts(1).as_bytes());
    let again = queue(&mut client);
    assert!(blocking_of(&again).is_some());
    assert_eq!(waits(&again), 1, "an unchanged reply waits before the next");
    let _ = client.on_playlist(with_parts(2).as_bytes());
    assert_eq!(waits(&queue(&mut client)), 0, "an advancing reply does not");
}
