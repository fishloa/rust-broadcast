use crate::support;

use broadcast_client::{Config, ErrorKind, Event, SourceKind, Status};
use support::fmp4_split::{rebase_absolute_offsets, split};
use support::hls_host::{Host, hls_config};

const BASE: &str = "http://origin.test/v";
const PLAYLIST_URL: &str = "http://origin.test/v/index.m3u8";
const TINY_BODY_CAP: usize = 16;

fn errors(events: &[Event]) -> Vec<(ErrorKind, bool)> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::Error { kind, fatal } => Some((kind.clone(), *fatal)),
            _ => None,
        })
        .collect()
}

fn samples(events: &[Event]) -> usize {
    events
        .iter()
        .filter(|e| matches!(e, Event::Sample { .. }))
        .count()
}

fn ended(events: &[Event]) -> bool {
    events
        .iter()
        .any(|e| matches!(e, Event::Status(Status::Ended)))
}

fn vod(segments: usize) -> Vec<u8> {
    let mut p = String::from(
        "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:10\n#EXT-X-PLAYLIST-TYPE:VOD\n\
         #EXT-X-MAP:URI=\"init.mp4\"\n",
    );
    for i in 0..segments {
        p.push_str(&format!("#EXTINF:1.0,\ns{i}.m4s\n"));
    }
    p.push_str("#EXT-X-ENDLIST\n");
    p.into_bytes()
}

fn play_fragments(fixture: &str, rebase: bool) -> (Vec<Event>, usize) {
    let bytes = test_fixtures::read(fixture);
    let parts = split(&bytes).unwrap();
    let init_len = parts.init.len() as u64;
    let mut h = Host::new(PLAYLIST_URL, hls_config());
    h.ok(PLAYLIST_URL, vod(parts.segments.len()));
    h.ok(&format!("{BASE}/init.mp4"), parts.init);
    let count = parts.segments.len();
    for (i, s) in parts.segments.into_iter().enumerate() {
        let body = if rebase {
            rebase_absolute_offsets(s, init_len)
        } else {
            s
        };
        h.ok(&format!("{BASE}/s{i}.m4s"), body);
    }
    h.run_to_end();
    (h.events, count)
}

fn damaged_reports(events: &[Event]) -> usize {
    errors(events)
        .iter()
        .filter(|(k, fatal)| {
            !*fatal
                && matches!(
                    k,
                    ErrorKind::UnsupportedContainer {
                        reason: "damaged_fragment"
                    }
                )
        })
        .count()
}

const ABSOLUTE_OFFSET_FIXTURES: [&str; 3] = [
    "mp4/prft.mp4",
    "mp4/frag/mpeg2video.frag.mp4",
    "mp4/llcmaf/ll-chunked.mp4",
];

#[test]
fn a_progressive_mp4_served_as_hls_ends_fatal_not_empty() {
    let prog = test_fixtures::read("mp4/h264-aac-prog.mp4");
    let mut h = Host::new(PLAYLIST_URL, hls_config());
    h.ok(PLAYLIST_URL, vod(1));
    h.ok(&format!("{BASE}/init.mp4"), prog.clone());
    h.ok(&format!("{BASE}/s0.m4s"), prog);
    h.run_to_end();
    let errs = errors(&h.events);
    assert!(
        errs.contains(&(
            ErrorKind::UnsupportedContainer {
                reason: "non_fragmented_mp4"
            },
            true
        )),
        "{errs:?}"
    );
    assert!(!ended(&h.events));
    assert_eq!(samples(&h.events), 0);
}

/// The `moof` of a segment with its first child's framing destroyed.
fn damage_first_moof(mut segment: Vec<u8>) -> Vec<u8> {
    let moof = segment
        .windows(4)
        .position(|w| w == b"moof")
        .expect("a moof in the segment");
    segment[moof + 8..moof + 12].copy_from_slice(&2u32.to_be_bytes());
    segment
}

#[test]
fn absolute_offsets_resolve_against_the_whole_stream() {
    // One streaming demux per init segment keeps the whole stream in one
    // address space, so a `tfhd` base-data-offset naming the fragment's place
    // in the whole file resolves without rebasing. The per-segment
    // concatenation this used to be demuxed as had to report it as damage.
    for fixture in ABSOLUTE_OFFSET_FIXTURES {
        let (events, _) = play_fragments(fixture, false);
        assert!(
            errors(&events).is_empty(),
            "{fixture}: {:?}",
            errors(&events)
        );
        assert!(samples(&events) > 0, "{fixture}");
        assert!(ended(&events), "{fixture}");
    }
}

// Known gap, issue #4244: the HLS demux is the shared
// `transmux::segment_demux::SegmentDemux`, which after a damaged fragment
// replays its init into the next segment. Re-enabling this is the exit
// condition for #4244.
#[ignore = "issue #4244: damaged-then-clean sequence loses a segment"]
#[test]
fn a_damaged_fragment_is_reported_once_and_the_rest_plays() {
    let bytes = test_fixtures::read("mp4/cmaf/av-frag.mp4");
    let parts = split(&bytes).expect("split");
    let mut h = Host::new(PLAYLIST_URL, hls_config());
    h.ok(PLAYLIST_URL, vod(parts.segments.len()));
    h.ok(&format!("{BASE}/init.mp4"), parts.init);
    for (i, segment) in parts.segments.into_iter().enumerate() {
        let body = if i == 0 {
            damage_first_moof(segment)
        } else {
            segment
        };
        h.ok(&format!("{BASE}/s{i}.m4s"), body);
    }
    h.run_to_end();
    assert_eq!(damaged_reports(&h.events), 1, "{:?}", errors(&h.events));
    assert!(samples(&h.events) > 0, "the rest plays");
    assert!(ended(&h.events));
}

#[test]
fn the_same_fragments_with_resolvable_offsets_report_nothing() {
    for fixture in ABSOLUTE_OFFSET_FIXTURES {
        let (events, _) = play_fragments(fixture, true);
        assert!(
            errors(&events).is_empty(),
            "{fixture}: {:?}",
            errors(&events)
        );
        assert!(samples(&events) > 0, "{fixture}");
    }
}

fn tiny_cap_config(playlist: bool) -> Config {
    let mut c = {
        let mut new_config = hls_config();
        new_config.kind = SourceKind::Hls;
        new_config
    };
    if playlist {
        c.max_manifest_bytes = TINY_BODY_CAP;
    } else {
        c.max_segment_bytes = TINY_BODY_CAP;
    }
    c
}

#[test]
fn an_oversized_playlist_names_the_cap_that_was_hit() {
    let mut h = Host::new(PLAYLIST_URL, tiny_cap_config(true));
    h.ok(PLAYLIST_URL, vod(3));
    h.run_until(|evs| !errors(evs).is_empty(), 200);
    let errs = errors(&h.events);
    assert_eq!(
        errs,
        vec![(
            ErrorKind::BodyTooLarge {
                field: "max_manifest_bytes"
            },
            false
        )]
    );
}

#[test]
fn an_oversized_segment_names_the_cap_that_was_hit_once() {
    let bytes = test_fixtures::read("mp4/h264-aac-frag.mp4");
    let parts = split(&bytes).unwrap();
    let mut h = Host::new(PLAYLIST_URL, tiny_cap_config(false));
    h.ok(PLAYLIST_URL, vod(parts.segments.len()));
    h.ok(&format!("{BASE}/init.mp4"), parts.init);
    for (i, s) in parts.segments.into_iter().enumerate() {
        h.ok(&format!("{BASE}/s{i}.m4s"), s);
    }
    h.run_until(|evs| evs.len() > 40, 400);
    let too_large: Vec<_> = errors(&h.events)
        .into_iter()
        .filter(|(k, _)| matches!(k, ErrorKind::BodyTooLarge { .. }))
        .collect();
    assert_eq!(
        too_large,
        vec![(
            ErrorKind::BodyTooLarge {
                field: "max_segment_bytes"
            },
            false
        )]
    );
}
