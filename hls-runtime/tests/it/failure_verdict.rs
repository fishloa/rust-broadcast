//! The client owns the failure verdict: it counts consecutive failures per
//! fetch against the caller's bounds and says whether to retry, give up or
//! (for a live Part/Segment) that it has skipped the resource itself.
//!
//! Spec: RFC 8216 §6.3.4 (a client may skip a segment it cannot load),
//! ISO/IEC 13818-1 §2.4.3.2 (TS packets).

use core::num::NonZeroUsize;

use broadcast_net::backoff::RetryLimit;
use broadcast_net::failures::Failure;
use hls_runtime::client::{
    FailedFetch, FailureVerdict, HlsClient, HlsClientConfig, Output, ResourceId, SkipReason,
};
use url::Url;

const URL: &str = "http://origin/v/media.m3u8";
const LIMIT: u32 = 3;
const SEG0: ResourceId = ResourceId::Segment {
    msn: broadcast_hls::MediaSequence::new(0),
};
const SEG1: ResourceId = ResourceId::Segment {
    msn: broadcast_hls::MediaSequence::new(1),
};

fn ts(name: &str) -> Vec<u8> {
    std::fs::read(test_fixtures::path(&format!("hls/ts-hls/{name}"))).unwrap()
}

fn vod() -> &'static str {
    "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:0\n\
     #EXTINF:2.0,\nindex0.ts\n#EXTINF:1.0,\nindex1.ts\n#EXT-X-ENDLIST\n"
}

fn live() -> &'static str {
    "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:0\n\
     #EXTINF:2.0,\nindex0.ts\n#EXTINF:1.0,\nindex1.ts\n"
}

fn client(max_segment_failures: u32, max_playlist_failures: RetryLimit) -> HlsClient {
    let mut client = HlsClient::new(
        HlsClientConfig::new(
            Url::parse(URL).expect("URL"),
            test_harness::collect::ts_limits(),
            crate::client_bounds::limits(),
            crate::client_bounds::bounds()
                .with_max_segment_failures(max_segment_failures)
                .with_max_playlist_failures(max_playlist_failures),
            test_harness::isobmff_limits(),
        )
        .with_max_queued_output_bytes(NonZeroUsize::MAX),
    );
    while client.poll().is_some() {}
    client
}

fn at_most(n: u32) -> RetryLimit {
    RetryLimit::AtMost(core::num::NonZeroU32::new(n).unwrap())
}

fn drain(client: &mut HlsClient) {
    while client.poll().is_some() {}
}

fn outputs(client: &mut HlsClient) -> Vec<Output> {
    std::iter::from_fn(|| client.next_output()).collect()
}

fn fail(client: &mut HlsClient, id: ResourceId, failure: Failure) -> FailureVerdict {
    client
        .on_failure(FailedFetch::Resource(id), failure)
        .expect("no damage policy refuses")
}

#[test]
fn a_live_segment_is_retried_then_skipped_at_the_callers_limit() {
    let mut c = client(LIMIT, RetryLimit::Forever);
    c.on_playlist(live().as_bytes()).unwrap();
    drain(&mut c);
    c.on_resource(SEG0, &ts("index0.ts")).unwrap();
    let _ = outputs(&mut c);

    assert_eq!(
        fail(&mut c, SEG1, Failure::Status(503)),
        FailureVerdict::Retry { attempt: 1 }
    );
    assert_eq!(
        fail(&mut c, SEG1, Failure::Timeout),
        FailureVerdict::Retry { attempt: 2 }
    );
    assert_eq!(
        fail(&mut c, SEG1, Failure::Status(404)),
        FailureVerdict::Skipped {
            last: Failure::Status(404)
        }
    );
    let after = outputs(&mut c);
    assert!(
        after.iter().any(|o| matches!(o, Output::Damage(_))),
        "{after:?}"
    );
    assert_eq!(
        after
            .iter()
            .filter(|o| matches!(o, Output::Discontinuity))
            .count(),
        1,
        "{after:?}"
    );
    assert!(
        !c.retry_resource(SEG1),
        "a skipped segment is never retried"
    );
}

#[test]
fn a_vod_segment_gives_up_at_the_callers_limit_without_skipping() {
    let mut c = client(LIMIT, RetryLimit::Forever);
    c.on_playlist(vod().as_bytes()).unwrap();
    drain(&mut c);
    for attempt in 1..LIMIT {
        assert_eq!(
            fail(&mut c, SEG0, Failure::Transport),
            FailureVerdict::Retry { attempt }
        );
        assert!(c.retry_resource(SEG0));
        drain(&mut c);
    }
    assert_eq!(
        fail(&mut c, SEG0, Failure::Status(500)),
        FailureVerdict::GiveUp {
            last: Failure::Status(500)
        }
    );
    assert!(
        !outputs(&mut c)
            .iter()
            .any(|o| matches!(o, Output::Discontinuity))
    );
}

#[test]
fn a_failing_playlist_reload_gives_up_at_the_callers_limit() {
    let mut c = client(u32::MAX, at_most(2));
    assert_eq!(
        c.on_failure(FailedFetch::Playlist, Failure::Timeout)
            .unwrap(),
        FailureVerdict::Retry { attempt: 1 }
    );
    assert_eq!(
        c.on_failure(FailedFetch::Playlist, Failure::Status(502))
            .unwrap(),
        FailureVerdict::GiveUp {
            last: Failure::Status(502)
        }
    );
}

#[test]
fn an_accepted_playlist_restarts_the_playlist_count() {
    let mut c = client(u32::MAX, at_most(2));
    assert_eq!(
        c.on_failure(FailedFetch::Playlist, Failure::Transport)
            .unwrap(),
        FailureVerdict::Retry { attempt: 1 }
    );
    c.on_playlist(live().as_bytes()).unwrap();
    assert_eq!(
        c.on_failure(FailedFetch::Playlist, Failure::Transport)
            .unwrap(),
        FailureVerdict::Retry { attempt: 1 },
        "the delivery reset the count"
    );
}

#[test]
fn two_segments_count_their_failures_independently() {
    let mut c = client(LIMIT, RetryLimit::Forever);
    c.on_playlist(live().as_bytes()).unwrap();
    drain(&mut c);
    assert_eq!(
        fail(&mut c, SEG0, Failure::Transport),
        FailureVerdict::Retry { attempt: 1 }
    );
    assert_eq!(
        fail(&mut c, SEG1, Failure::Transport),
        FailureVerdict::Retry { attempt: 1 }
    );
    assert_eq!(
        fail(&mut c, SEG0, Failure::Transport),
        FailureVerdict::Retry { attempt: 2 }
    );
    assert_eq!(
        fail(&mut c, SEG1, Failure::Transport),
        FailureVerdict::Retry { attempt: 2 }
    );
}

#[test]
fn two_renditions_count_their_failures_independently() {
    let mut video = client(LIMIT, at_most(2));
    let mut audio = client(LIMIT, at_most(2));
    for c in [&mut video, &mut audio] {
        c.on_playlist(live().as_bytes()).unwrap();
        drain(c);
    }
    assert_eq!(
        fail(&mut video, SEG1, Failure::Timeout),
        FailureVerdict::Retry { attempt: 1 }
    );
    assert_eq!(
        fail(&mut video, SEG1, Failure::Timeout),
        FailureVerdict::Retry { attempt: 2 }
    );
    assert_eq!(
        fail(&mut audio, SEG1, Failure::Timeout),
        FailureVerdict::Retry { attempt: 1 },
        "the audio rendition does not inherit the video count"
    );
    assert_eq!(
        video
            .on_failure(FailedFetch::Playlist, Failure::Timeout)
            .unwrap(),
        FailureVerdict::Retry { attempt: 1 }
    );
    assert_eq!(
        audio
            .on_failure(FailedFetch::Playlist, Failure::Timeout)
            .unwrap(),
        FailureVerdict::Retry { attempt: 1 }
    );
}

#[test]
fn a_delivered_segment_restarts_its_count() {
    let mut c = client(LIMIT, RetryLimit::Forever);
    c.on_playlist(vod().as_bytes()).unwrap();
    drain(&mut c);
    assert_eq!(
        fail(&mut c, SEG0, Failure::Transport),
        FailureVerdict::Retry { attempt: 1 }
    );
    assert_eq!(
        fail(&mut c, SEG0, Failure::Transport),
        FailureVerdict::Retry { attempt: 2 }
    );
    assert!(c.retry_resource(SEG0));
    drain(&mut c);
    c.on_resource(SEG0, &ts("index0.ts")).unwrap();
    assert_eq!(
        fail(&mut c, SEG0, Failure::Transport),
        FailureVerdict::Retry { attempt: 1 },
        "delivery cleared the earlier failures"
    );
}

#[test]
fn a_limit_of_zero_makes_the_first_failure_final() {
    let mut c = client(0, at_most(1));
    assert_eq!(
        c.on_failure(FailedFetch::Playlist, Failure::Timeout)
            .unwrap(),
        FailureVerdict::GiveUp {
            last: Failure::Timeout
        }
    );
}

fn seg(n: u64) -> ResourceId {
    ResourceId::Segment {
        msn: broadcast_hls::MediaSequence::new(n),
    }
}

fn vod_three() -> &'static str {
    "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:0\n\
     #EXTINF:2.0,\nindex0.ts\n#EXTINF:2.0,\nindex1.ts\n#EXTINF:2.0,\nindex2.ts\n#EXT-X-ENDLIST\n"
}

#[test]
fn a_vod_ends_after_a_middle_segment_is_skipped_past_its_retry_budget() {
    let mut c = client(1, RetryLimit::Forever);
    c.on_playlist(vod_three().as_bytes()).unwrap();
    drain(&mut c);
    let verdict = fail(&mut c, seg(1), Failure::Status(500));
    assert_eq!(
        verdict,
        FailureVerdict::GiveUp {
            last: Failure::Status(500)
        }
    );
    c.skip_resource_due_to(seg(1), SkipReason::Unusable)
        .unwrap();
    let after_skip = outputs(&mut c);
    assert!(
        after_skip.iter().any(|o| matches!(o, Output::Damage(_))),
        "{after_skip:?}"
    );
    c.on_resource(seg(0), &ts("index0.ts")).unwrap();
    c.on_resource(seg(2), &ts("index1.ts")).unwrap();
    let outs = outputs(&mut c);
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
fn a_vod_ends_after_the_last_segment_is_skipped() {
    let mut c = client(1, RetryLimit::Forever);
    c.on_playlist(vod_three().as_bytes()).unwrap();
    drain(&mut c);
    let verdict = fail(&mut c, seg(2), Failure::Status(404));
    assert!(matches!(verdict, FailureVerdict::GiveUp { .. }));
    c.skip_resource_due_to(seg(2), SkipReason::NotFound)
        .unwrap();
    let skip_outs = outputs(&mut c);
    assert!(
        skip_outs.iter().any(|o| matches!(o, Output::Damage(_))),
        "{skip_outs:?}"
    );
    c.on_resource(seg(0), &ts("index0.ts")).unwrap();
    c.on_resource(seg(1), &ts("index1.ts")).unwrap();
    let outs = outputs(&mut c);
    assert!(
        outs.iter().any(|o| matches!(o, Output::EndOfStream)),
        "a VOD whose last segment was skipped still ends: {outs:?}"
    );
}
