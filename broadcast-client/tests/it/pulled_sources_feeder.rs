//! A pull of segments (HLS, DASH, Smooth) shares the TS sources' pipeline, with the buffer
//! controller left out because the playout gate serves it (#5334): the feeder knows the announced
//! tracks, and a host hint reaches no controller.

use broadcast_client::Session;
use broadcast_core::stage::Instant;
use buffering_runtime::Hint;

use crate::support::hls_host::{self, TS_PLAYLIST_URL};

const FIRST_SEGMENTS: usize = 2;

fn hls_host(config: broadcast_client::Config) -> hls_host::Host {
    let mut host = hls_host::Host::new(TS_PLAYLIST_URL, config);
    host.ok(TS_PLAYLIST_URL, hls_host::ts_playlist());
    for n in 0..FIRST_SEGMENTS {
        host.ok(
            &format!("http://origin.test/hls/index{n}.ts"),
            hls_host::ts_segment(n),
        );
    }
    host
}

fn played(host: &mut hls_host::Host) -> &Session {
    host.run_until(|events| events.iter().any(hls_host::is_ended), 4_000);
    &host.session
}

#[test]
fn a_pull_names_the_announced_tracks_as_its_default_rendered_set() {
    let mut host = hls_host(hls_host::hls_config());
    let (video, audio) = played(&mut host).default_rendered_tracks();
    assert!(video.is_some(), "no default video track");
    assert!(audio.is_some(), "no default audio track");
}

#[test]
fn a_host_hint_gives_a_pull_no_controller_to_feed() {
    let mut config = hls_host::hls_config();
    config.record_buffer_inputs = true;
    let mut host = hls_host(config);
    played(&mut host);
    host.session.drain_buffer_inputs().for_each(drop);
    host.session
        .hint(Hint::SourceError, Instant::from_micros(host.now));
    assert_eq!(
        host.session.drain_buffer_inputs().count(),
        0,
        "the hint reached a controller"
    );
}

#[test]
fn a_host_hint_before_the_first_poll_gives_a_pull_no_controller_either() {
    let mut config = hls_host::hls_config();
    config.record_buffer_inputs = true;
    let mut host = hls_host(config);
    host.session
        .hint(Hint::SourceError, Instant::from_micros(host.now));
    assert_eq!(
        host.session.drain_buffer_inputs().count(),
        0,
        "the hint reached a controller"
    );
}
