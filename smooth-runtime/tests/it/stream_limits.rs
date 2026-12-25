//! The caller's bounds on streams, chunks and fetches at once.

use smooth_runtime::{Action, Output, SmoothClientConfig};

use crate::common::{Host, Reply, fixture, is_ended, now};

fn many_streams(video: usize, audio: usize) -> Vec<u8> {
    let text = String::from_utf8(fixture("av/Manifest")).expect("utf8");
    let mut parts: Vec<&str> = text.split_inclusive("</StreamIndex>").collect();
    let tail = parts.pop().expect("a tail");
    let at = parts[0].find("<StreamIndex").expect("a stream");
    let (head, first_video) = parts[0].split_at(at);
    let named = |part: &str, kind: &str, k: usize| {
        part.replacen(
            &format!("Type=\"{kind}\""),
            &format!("Type=\"{kind}\" Name=\"{kind}{k}\""),
            1,
        )
    };
    let mut out = head.to_owned();
    for k in 0..video {
        out.push_str(&named(first_video, "video", k));
    }
    for k in 0..audio {
        out.push_str(&named(parts[1], "audio", k));
    }
    out.push_str(tail);
    out.into_bytes()
}

fn limited(tune: impl FnOnce(SmoothClientConfig) -> SmoothClientConfig, manifest: Vec<u8>) -> Host {
    let mut host = Host::new(tune(SmoothClientConfig::new(
        "http://localhost/Manifest",
        test_harness::isobmff_limits(),
        test_harness::limits::smooth_tuning(),
    )));
    host.serve_dir("av");
    host.route("Manifest", vec![Reply::Body(manifest)]);
    host
}

fn left_out_reports(host: &Host) -> Vec<(u64, u64)> {
    host.outputs
        .iter()
        .filter_map(|o| match o {
            Output::Damage(d) => match d.cause() {
                Some(broadcast_core::error::WireError::LimitExceeded(l)) => {
                    Some((l.limit, l.value))
                }
                _ => None,
            },
            _ => None,
        })
        .collect()
}

fn track_kinds(host: &Host) -> Vec<bool> {
    host.outputs
        .iter()
        .find_map(|o| match o {
            Output::Tracks(specs) => Some(specs.iter().map(|s| s.config.is_video()).collect()),
            _ => None,
        })
        .expect("tracks")
}

#[test]
fn streams_past_the_limit_are_left_out_after_the_first_video_and_audio() {
    let mut host = limited(|c| c.with_max_streams(3), many_streams(4, 2));
    host.run_until(|o| o.iter().any(is_ended));
    assert_eq!(track_kinds(&host), [true, true, false]);
    assert_eq!(left_out_reports(&host), [(3, 6)]);
    assert!(!host.samples().is_empty());
}

#[test]
fn a_manifest_within_the_limits_is_played_whole_with_no_report() {
    let mut host = limited(
        |c| c.with_max_streams(6).with_max_chunks(18),
        many_streams(4, 2),
    );
    host.run_until(|o| o.iter().any(is_ended));
    assert_eq!(track_kinds(&host).len(), 6);
    assert!(left_out_reports(&host).is_empty());
}

#[test]
fn chunks_past_the_total_leave_out_whole_streams() {
    let mut host = limited(|c| c.with_max_chunks(8), many_streams(4, 2));
    host.run_until(|o| o.iter().any(is_ended));
    assert_eq!(track_kinds(&host), [true, false]);
    assert_eq!(left_out_reports(&host), [(8, 18)]);
}

#[test]
fn fetches_at_once_are_bounded_and_every_stream_still_plays_to_its_end() {
    for bound in 1..=3 {
        let bound = std::num::NonZeroUsize::new(bound).expect("not zero");
        let mut client = smooth_runtime::SmoothClient::new(
            SmoothClientConfig::new(
                "http://localhost/Manifest",
                test_harness::isobmff_limits(),
                test_harness::limits::smooth_tuning(),
            )
            .with_max_inflight_fragments(bound),
        );
        let mut waiting = std::collections::VecDeque::new();
        let mut most = 0;
        let mut fragments = 0;
        loop {
            while let Some(action) = client.poll(now(0)) {
                match action {
                    Action::FetchManifest { id, .. } => {
                        client.on_manifest(id, &many_streams(2, 2), now(0));
                    }
                    Action::FetchFragment { id, url, .. } => {
                        waiting.push_back((id, url));
                        most = most.max(waiting.len());
                    }
                    other => panic!("{other:?}"),
                }
            }
            while client.next_output().is_some() {}
            let Some((id, url)) = waiting.pop_front() else {
                break;
            };
            let path = url
                .path()
                .trim_start_matches('/')
                .replace("%28", "(")
                .replace("%29", ")");
            client.on_fragment(id, &fixture(&format!("av/{path}")), now(0));
            fragments += 1;
        }
        assert_eq!(most, bound.get());
        assert_eq!(fragments, 12);
        assert!(client.is_ended());
    }
}

/// A stream that starts late is asked for before the others go on, so what they hold back
/// until every track is known does not grow until the late one is given up.
#[test]
fn a_stream_not_announced_yet_is_fetched_before_the_others_go_on() {
    let mut late = String::from_utf8(many_streams(3, 1)).expect("utf8");
    let audio = late.find("Name=\"audio0\"").expect("the audio stream");
    let first = audio + late[audio..].find("<c ").expect("its chunks");
    late.insert_str(first + "<c ".len(), "t=\"900000000\" ");
    let mut host = limited(
        |c| c.with_max_inflight_fragments(std::num::NonZeroUsize::new(2).expect("not zero")),
        late.into_bytes(),
    );
    host.route(
        "QualityLevels(98429)/Fragments(audio=900000000)",
        vec![Reply::Body(fixture(
            "av/QualityLevels(98429)/Fragments(audio=0)",
        ))],
    );
    host.run_until(|o| o.iter().any(|o| matches!(o, Output::Tracks(_))));
    let position = host
        .requested
        .iter()
        .position(|url| url.contains("audio="))
        .expect("the audio stream is asked for");
    assert!(
        position <= 4,
        "asked {position} requests in: {:?}",
        host.requested
    );
}
