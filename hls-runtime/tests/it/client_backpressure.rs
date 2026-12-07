use std::num::NonZeroUsize;

use hls_runtime::client::{Action, HlsClient, HlsClientConfig, Output};
use url::Url;

const URL: &str = "http://origin/live/media.m3u8";
const TS_PACKET_LEN: usize = 188;
const LEADING_PACKETS_DROPPED: usize = 3;
const SEGMENTS: u64 = 6;
const BOUND_BYTES: usize = 1;

fn segment() -> Vec<u8> {
    test_fixtures::read("hls/ts-hls/index0.ts")[TS_PACKET_LEN * LEADING_PACKETS_DROPPED..].to_vec()
}

fn playlist() -> String {
    let mut text = String::from(
        "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:1\n",
    );
    for msn in 1..=SEGMENTS {
        text.push_str(&format!("#EXTINF:2.0,\nseg{msn}.ts\n"));
    }
    text.push_str("#EXT-X-ENDLIST\n");
    text
}

struct Host {
    client: HlsClient,
    body: Vec<u8>,
    fetches: usize,
    samples: usize,
}

impl Host {
    fn new(bound: NonZeroUsize) -> Self {
        let config = HlsClientConfig::new(
            Url::parse(URL).expect("URL"),
            test_harness::collect::ts_limits(),
            crate::client_bounds::limits(),
            crate::client_bounds::bounds(),
            test_harness::isobmff_limits(),
        )
        .with_max_queued_output_bytes(bound);
        let mut host = Self {
            client: HlsClient::new(config),
            body: segment(),
            fetches: 0,
            samples: 0,
        };
        let Some(Action::FetchPlaylist(_)) = host.client.poll() else {
            panic!("the first action is the playlist fetch");
        };
        host.client
            .on_playlist(playlist().as_bytes())
            .expect("playlist");
        host
    }

    fn serve_all(&mut self) {
        while let Some(action) = self.client.poll() {
            if let Action::FetchResource { id, .. } = action {
                self.fetches += 1;
                self.client.on_resource(id, &self.body).expect("segment");
            }
        }
    }

    fn drain(&mut self) -> usize {
        let mut taken = 0;
        while let Some(output) = self.client.next_output() {
            taken += 1;
            if let Output::Samples { samples, .. } = output {
                self.samples += samples.len();
            }
        }
        taken
    }
}

#[test]
fn a_consumer_that_stops_reading_holds_the_queue_at_the_bound_and_issues_no_fetch() {
    let mut open = Host::new(NonZeroUsize::MAX);
    loop {
        open.serve_all();
        if open.drain() == 0 {
            break;
        }
    }
    assert_eq!(open.fetches, usize::try_from(SEGMENTS).expect("small"));

    let mut host = Host::new(NonZeroUsize::new(BOUND_BYTES).expect("non-zero"));
    host.serve_all();
    let stalled = host.fetches;
    assert!(host.client.queued_output_bytes() >= BOUND_BYTES);
    assert!(stalled < open.fetches, "the stall stopped the pull");
    assert!(host.client.poll().is_none());
    assert_eq!(host.fetches, stalled);

    loop {
        host.serve_all();
        if host.drain() == 0 {
            break;
        }
    }
    assert_eq!((host.fetches, host.samples), (open.fetches, open.samples));
}
