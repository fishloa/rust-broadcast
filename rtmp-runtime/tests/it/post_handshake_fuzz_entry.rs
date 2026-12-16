#[path = "../../../fuzz/support/rtmp_post_hs.rs"]
mod post_handshake;

use crate::support;

#[test]
fn post_handshake_seed_reaches_publish_state() {
    let capture = test_fixtures::read("rtmp/obs-publish.bin");
    let mut input = Vec::with_capacity(capture.len() - 3073 + 1);
    input.push(1);
    input.extend_from_slice(&capture[3073..]);

    let events = post_handshake::drive(&input, support::server_config());
    assert!(
        events.iter().any(|event| matches!(
            event,
            rtmp_runtime::server::ServerEvent::Publish { stream_key, .. } if stream_key == "k"
        )),
        "the seed must drive the public server session past connect/createStream/publish"
    );
}
