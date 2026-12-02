//! Every bound of [`ClientBounds`] is the caller's: each is exercised with a small value.

use core::num::NonZeroUsize;

use hls_runtime::client::{
    Action, ClientBounds, Error, HlsClient, HlsClientConfig, Output, ResourceId,
};
use url::Url;

const PLAYLIST_URL: &str = "http://origin/live/index.m3u8";

fn client(bounds: ClientBounds) -> HlsClient {
    HlsClient::new(HlsClientConfig::new(
        Url::parse(PLAYLIST_URL).expect("URL"),
        NonZeroUsize::MAX,
        test_harness::collect::ts_limits(),
        crate::client_bounds::limits(),
        bounds,
        test_harness::isobmff_limits(),
    ))
}

fn drive_ts(bytes: &[u8], bounds: ClientBounds) -> Vec<Output> {
    let playlist = "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:2\n\
                    #EXT-X-MEDIA-SEQUENCE:0\n#EXTINF:2.0,\nseg.ts\n#EXT-X-ENDLIST\n";
    let mut client = client(bounds);
    let mut outputs = Vec::new();
    loop {
        match client.poll() {
            Some(Action::FetchPlaylist { .. }) => client
                .on_playlist(playlist.as_bytes())
                .expect("playlist parses"),
            Some(Action::FetchResource { id, .. }) => {
                client.on_resource(id, bytes).expect("resource demuxes");
            }
            Some(Action::Wait(_)) => {}
            Some(other) => panic!("unexpected action: {other:?}"),
            None => break,
        }
        while let Some(o) = client.next_output() {
            outputs.push(o);
        }
    }
    outputs
}

fn sample_counts(outputs: &[Output]) -> (usize, usize) {
    let batches = outputs
        .iter()
        .filter(|o| matches!(o, Output::Samples { .. }))
        .count();
    let samples = outputs
        .iter()
        .map(|o| match o {
            Output::Samples { samples, .. } => samples.len(),
            _ => 0,
        })
        .sum();
    (batches, samples)
}

#[test]
fn a_ts_segment_is_demuxed_in_pieces_of_the_callers_size() {
    let Some(bytes) = test_fixtures::require_bytes(
        "ts/stimmungsgarten-sar-16-11-to-1-1-switch-zenith-tv.ts",
        "client_bounds_enforced",
    ) else {
        return;
    };
    let whole = ClientBounds {
        demux_feed_bytes: NonZeroUsize::new(bytes.len()).expect("a fixture"),
        max_outstanding_resource_fetches: NonZeroUsize::new(32).expect("non-zero"),
        ..crate::client_bounds::bounds()
    };
    let pieces = ClientBounds {
        demux_feed_bytes: NonZeroUsize::new(188 * 16).expect("non-zero"),
        max_outstanding_resource_fetches: NonZeroUsize::new(32).expect("non-zero"),
        ..crate::client_bounds::bounds()
    };
    let (whole_batches, whole_samples) = sample_counts(&drive_ts(&bytes, whole));
    let (piece_batches, piece_samples) = sample_counts(&drive_ts(&bytes, pieces));
    assert_eq!(piece_samples, whole_samples, "the same samples either way");
    assert!(
        piece_batches > whole_batches,
        "drained between pieces: {piece_batches} batches against {whole_batches}"
    );
}

#[test]
fn an_init_over_the_callers_size_is_refused() {
    let playlist = "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:2\n\
                    #EXT-X-MEDIA-SEQUENCE:0\n#EXT-X-MAP:URI=\"init.mp4\"\n\
                    #EXTINF:2.0,\nseg.m4s\n#EXT-X-ENDLIST\n";
    let mut client = client(ClientBounds {
        max_init_bytes: 16,
        ..crate::client_bounds::bounds()
    });
    assert!(matches!(client.poll(), Some(Action::FetchPlaylist(_))));
    client.on_playlist(playlist.as_bytes()).expect("parses");
    let mut refused = None;
    while let Some(action) = client.poll() {
        if let Action::FetchResource {
            id: ResourceId::Init,
            ..
        } = action
        {
            refused = client.on_resource(ResourceId::Init, &[0u8; 17]).err();
        }
    }
    assert!(
        matches!(
            refused,
            Some(Error::ResourceTooLarge {
                id: ResourceId::Init,
                len: 17,
                max: 16,
                ..
            })
        ),
        "{refused:?}"
    );
}

fn damaged_playlist(id: u64) -> String {
    format!(
        "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:0\n\
         #EXT-X-DATERANGE:ID=\"ad-{id}\",CLASS=\"x\"\n#EXTINF:2.0,\nseg.ts\n"
    )
}

fn damage_reports(client: &mut HlsClient) -> usize {
    let mut reports = 0;
    while let Some(output) = client.next_output() {
        if matches!(output, Output::Damage(_)) {
            reports += 1;
        }
    }
    reports
}

#[test]
fn the_memory_of_reported_diagnostics_is_the_callers_size() {
    let mut client = client(ClientBounds {
        max_reported_diagnostics: 2,
        ..crate::client_bounds::bounds()
    });
    let mut reports = 0;
    for id in [1, 2, 1, 1, 3, 1] {
        client
            .on_playlist(damaged_playlist(id).as_bytes())
            .expect("parses");
        reports += damage_reports(&mut client);
        while client.poll().is_some() {}
    }
    assert_eq!(
        reports, 5,
        "1 and 2 once each, 1 again after the memory filled and cleared, 3, then 1 once more"
    );
}
