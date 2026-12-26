//! #5224: when a source that started again with other settings replaces the
//! running session, on a simulated clock.

use std::time::Duration;

use broadcast_core::Profile;
use broadcast_core::stage::{Instant, Stage};
use bytes::Bytes;
use dash_runtime::ingest::takeover::{Offer, Posted, Successor, Takeover, TakeoverTimings};
use dash_runtime::ingest::{
    DashifIngestSession, IngestObject, ManifestFormat, ObjectKind, SegmentMedia, SegmentStart,
    Timeline,
};
use transmux::FragmentTrackData;
use transmux::pipeline::{build_init_segment, build_media_segment};

const SEGMENT: Duration = Duration::from_secs(2);
const MIN_SILENCE: Duration = Duration::from_secs(4);
const MAX_SILENCE: Duration = Duration::from_secs(20);
const MPD: ObjectKind = ObjectKind::Manifest(ManifestFormat::Dash);

fn ms(at: u64) -> Instant {
    Instant::from_millis(at)
}

fn mpd(ids: &[&str], extra: &str) -> Bytes {
    let sets: String = ids
        .iter()
        .map(|id| {
            format!(
                "<AdaptationSet mimeType=\"video/mp4\"><SegmentTemplate timescale=\"1\" \
                 duration=\"2\" initialization=\"$RepresentationID$/init.mp4\" \
                 media=\"$RepresentationID$/$Number$.m4s\"/><Representation id=\"{id}\" \
                 bandwidth=\"1\"/></AdaptationSet>"
            )
        })
        .collect();
    format!(
        "<MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" type=\"dynamic\" minBufferTime=\"PT1S\" \
         profiles=\"urn:mpeg:dash:profile:isoff-live:2011\" {extra}><Period id=\"1\" \
         start=\"PT0S\">{sets}</Period></MPD>"
    )
    .into()
}

fn init(fixture: &str, video: bool) -> Bytes {
    let ts = test_fixtures::read(fixture);
    let media = test_harness::collect::media_from_ts(&ts[..]).expect("demux");
    let track = media
        .tracks
        .iter()
        .find(|t| t.spec.config.is_video() == video)
        .expect("track");
    build_init_segment(std::slice::from_ref(&track.spec), media.movie_timescale)
        .expect("init")
        .into()
}

fn header(id: &str) -> ObjectKind {
    ObjectKind::Header {
        representation_id: id.into(),
    }
}

/// A source running since 0 with the given tracks, one two-second segment of
/// each every two seconds, posted at once: gone after six seconds of silence.
struct Rig {
    takeover: Takeover,
    old: Bytes,
    new: Bytes,
    audio: Bytes,
    uploads: u64,
}

use Timeline::{Continues, Jumps};

impl Rig {
    fn new() -> Rig {
        Rig {
            takeover: Takeover::new(
                TakeoverTimings::for_profile(Profile::Server)
                    .with_min_silence(MIN_SILENCE)
                    .with_max_silence(MAX_SILENCE),
            ),
            old: init("ts/h264-aac.ts", true),
            new: init("ts/hevc/main.ts", true),
            audio: init("ts/h264-aac.ts", false),
            uploads: 0,
        }
    }

    fn running(ids: &[&str], until_ms: u64) -> Rig {
        let mut rig = Rig::new();
        rig.feed(&MPD, &mpd(ids, ""), 0);
        for id in ids {
            let body = if *id == "a" { &rig.audio } else { &rig.old }.clone();
            rig.feed(&header(id), &body, 0);
        }
        let mut at = 0;
        while at <= until_ms {
            for id in ids {
                rig.post(id, Continues, at);
            }
            at += 2000;
        }
        rig
    }

    fn feed(&mut self, kind: &ObjectKind, body: &Bytes, at: u64) {
        assert_eq!(self.offer(kind, body, at), Offer::Running);
        let posted = Posted::read(kind.clone(), body.clone(), &crate::common::ingest_config());
        self.takeover.accepted(&posted, ms(at));
    }

    fn offer(&mut self, kind: &ObjectKind, body: &Bytes, at: u64) -> Offer {
        self.offer_since(kind, body, at, at)
    }

    fn offer_since(&mut self, kind: &ObjectKind, body: &Bytes, since: u64, at: u64) -> Offer {
        let posted = Posted::read(kind.clone(), body.clone(), &crate::common::ingest_config());
        self.takeover.offer(&posted, ms(since), ms(at))
    }

    fn begin(&mut self, id: &str, timeline: Timeline, at: u64) -> (u64, Option<Successor>) {
        let successor = self.takeover.segment(id, Some(timeline), ms(at));
        self.uploads += 1;
        self.takeover.began(self.uploads, id, ms(at));
        self.takeover.received(self.uploads, Some(timeline), ms(at));
        (self.uploads, successor)
    }

    fn end(&mut self, upload: u64, at: u64) {
        self.takeover
            .ended(upload, SegmentMedia::new(SEGMENT, SEGMENT), ms(at));
    }

    fn post(&mut self, id: &str, timeline: Timeline, at: u64) -> Option<Successor> {
        let (upload, successor) = self.begin(id, timeline, at);
        self.end(upload, at);
        successor
    }
}

fn names(successor: &Successor) -> Vec<&str> {
    successor.tracks.iter().map(|(id, _)| id.as_str()).collect()
}

/// The new source's audio goes on under its unchanged header meanwhile, in an
/// upload that never ends.
#[test]
fn a_changed_header_is_taken_once_the_old_source_is_silent() {
    let mut rig = Rig::running(&["v", "a"], 10_000);
    let (new, audio) = (rig.new.clone(), rig.audio.clone());
    rig.feed(&header("a"), &audio, 11_000);
    let (open, _) = rig.begin("a", Jumps, 11_000);
    assert_eq!(
        rig.offer(&header("v"), &new, 11_000),
        Offer::Wait(ms(16_000))
    );
    rig.takeover.received(open, Some(Jumps), ms(15_000));
    assert_eq!(
        rig.offer_since(&header("v"), &new, 11_000, 15_999),
        Offer::Wait(ms(16_000))
    );
    assert_eq!(
        rig.offer_since(&header("v"), &new, 11_000, 16_000),
        Offer::Taken
    );
    rig.takeover.received(open, Some(Jumps), ms(16_100));
    let successor = rig.post("v", Jumps, 16_200).expect("the new session");
    assert_eq!(names(&successor), ["v", "a"]);
    assert_eq!(successor.tracks[0].1, new);
    assert_eq!(successor.tracks[1].1, audio);
    assert_eq!(successor.uploads, [open]);
    assert!(rig.post("v", Continues, 18_000).is_none(), "once");
}

/// One request per segment for the unchanged track.
#[test]
fn the_new_source_s_other_tracks_may_send_segments_meanwhile() {
    let mut rig = Rig::running(&["v", "a"], 10_000);
    let (new, audio) = (rig.new.clone(), rig.audio.clone());
    rig.feed(&header("a"), &audio, 10_500);
    assert_eq!(
        rig.offer(&header("v"), &new, 10_500),
        Offer::Wait(ms(16_000))
    );
    rig.post("a", Jumps, 10_600);
    for at in [12_600, 14_600] {
        rig.post("a", Continues, at);
    }
    assert_eq!(
        rig.offer_since(&header("v"), &new, 10_500, 16_000),
        Offer::Taken
    );
    assert!(rig.post("a", Continues, 16_600).is_none());
    assert!(rig.post("v", Jumps, 16_700).is_some());
}

/// Whatever a second source posts, and whatever becomes of the timeline of the
/// running one.
#[test]
fn a_second_source_never_replaces_a_running_one() {
    for timeline in [Continues, Jumps] {
        let mut rig = Rig::running(&["v"], 10_000);
        let (new, audio) = (rig.new.clone(), rig.audio.clone());
        for at in (11_000..40_000).step_by(2000) {
            assert_eq!(rig.offer(&MPD, &mpd(&["v", "a"], ""), at), Offer::Taken);
            for (id, body) in [("v", &new), ("a", &audio)] {
                assert!(matches!(rig.offer(&header(id), body, at), Offer::Wait(_)));
            }
            assert!(rig.post("v", timeline, at + 1000).is_none());
            for (id, body) in [("v", &new), ("a", &audio)] {
                assert_eq!(
                    rig.offer_since(&header(id), body, at, at + 1000),
                    Offer::Running,
                    "left to the running session, which refuses it"
                );
            }
            assert_eq!(rig.takeover.groupings().count(), 0);
        }
    }
}

/// Chunks of 40 ms and stalls just below the shortest silence.
#[test]
fn a_low_latency_source_may_stall() {
    let mut rig = Rig::new();
    rig.feed(&MPD, &mpd(&["v"], ""), 0);
    let (old, new) = (rig.old.clone(), rig.new.clone());
    rig.feed(&header("v"), &old, 0);
    let frame = Duration::from_millis(40);
    let mut at = 0;
    for _ in 0..5 {
        let (upload, successor) = rig.begin("v", Continues, at);
        assert!(successor.is_none());
        rig.takeover
            .received(upload, Some(Continues), ms(at + 1000));
        rig.takeover.ended(
            upload,
            SegmentMedia::new(Duration::from_secs(1), frame),
            ms(at + 1000),
        );
        at += 1000;
        for wait in (0..3999).step_by(100) {
            assert_eq!(
                rig.offer(&header("v"), &new, at + wait),
                Offer::Wait(ms(at + 4000))
            );
        }
        at += 3999;
    }
}

/// A sparse text track is silent for minutes while the others go on.
#[test]
fn a_sparse_track_is_not_taken_while_the_others_run() {
    let mut rig = Rig::new();
    let (old, audio, new) = (rig.old.clone(), rig.audio.clone(), rig.new.clone());
    rig.feed(&MPD, &mpd(&["v", "t"], ""), 0);
    rig.feed(&header("v"), &old, 0);
    rig.feed(&header("t"), &audio, 0);
    rig.post("t", Continues, 0);
    for at in (0..60_000).step_by(2000) {
        assert!(rig.post("v", Continues, at).is_none());
        assert!(matches!(
            rig.offer(&header("t"), &new, at + 500),
            Offer::Wait(_)
        ));
        assert_eq!(rig.takeover.groupings().count(), 0);
    }
    assert!(rig.post("t", Jumps, 60_000).is_none());
}

/// A second source posts every header, the unchanged ones too.
#[test]
fn repeated_headers_do_not_hide_a_running_source() {
    let mut rig = Rig::running(&["v", "t"], 10_000);
    let (old, new) = (rig.old.clone(), rig.new.clone());
    for at in (10_000..60_000).step_by(2000) {
        rig.feed(&header("v"), &old, at + 100);
        assert!(matches!(
            rig.offer(&header("t"), &new, at + 100),
            Offer::Running | Offer::Wait(_)
        ));
        assert!(rig.post("v", Continues, at + 2000).is_none());
        assert_eq!(rig.takeover.groupings().count(), 0);
    }
    assert!(rig.post("t", Jumps, 62_100).is_none());
}

/// The running source is back after an outage in which another one's header or
/// MPD was taken: what was taken is dropped, not played.
#[test]
fn the_running_source_comes_back() {
    let outage = |rig: &mut Rig| {
        let new = rig.new.clone();
        assert_eq!(rig.offer(&header("v"), &new, 30_000), Offer::Taken);
        assert!(rig.takeover.is_open_question());
    };
    let mut rig = Rig::running(&["v"], 10_000);
    outage(&mut rig);
    assert!(rig.post("v", Continues, 31_000).is_none(), "its timeline");
    assert!(!rig.takeover.is_open_question());

    let mut rig = Rig::running(&["v"], 10_000);
    outage(&mut rig);
    let (old, new) = (rig.old.clone(), rig.new.clone());
    rig.feed(&header("v"), &old, 31_000);
    assert_eq!(
        rig.offer(&header("v"), &new, 31_100),
        Offer::Wait(ms(37_000))
    );
    assert!(rig.post("v", Jumps, 32_000).is_none(), "its header");

    let mut rig = Rig::running(&["v", "a"], 10_000);
    outage(&mut rig);
    rig.post("a", Jumps, 31_000);
    assert!(rig.post("v", Jumps, 32_000).is_none(), "its other track");

    let mut rig = Rig::running(&["v"], 10_000);
    outage(&mut rig);
    assert!(rig.post("v", Jumps, 50_000).is_none(), "forgotten");

    let mut rig = Rig::running(&["v"], 10_000);
    assert_eq!(rig.offer(&MPD, &mpd(&["v", "a"], ""), 30_000), Offer::Taken);
    assert_eq!(rig.takeover.groupings().count(), 1);
    rig.feed(&MPD, &mpd(&["v"], ""), 31_000);
    assert_eq!(rig.takeover.groupings().count(), 0, "its MPD");
}

/// An MPD whose names are other objects of the running session.
#[test]
fn a_manifest_that_misreads_the_running_names_is_ignored() {
    let running = String::from_utf8(mpd(&["v"], "").to_vec()).unwrap();
    for (from, to) in [
        (
            "$RepresentationID$/init.mp4",
            "$RepresentationID$/$Number$.m4s",
        ),
        ("$RepresentationID$/init.mp4", "$RepresentationID$/106.m4s"),
        (
            "$RepresentationID$/$Number$.m4s",
            "$RepresentationID$/$Number$nit.mp4",
        ),
    ] {
        let mut rig = Rig::running(&["v"], 10_000);
        let evil = Bytes::from(running.replace(from, to));
        for at in [11_000, 60_000] {
            let offer = rig.offer(&MPD, &evil, at);
            if to.contains("nit") {
                assert_eq!(offer, Offer::Taken, "no name in common");
            } else {
                assert_eq!(offer, Offer::Running, "{to}");
                assert_eq!(rig.takeover.groupings().count(), 0);
            }
        }
    }
}

/// The new one's segments would be the running one's init segment.
#[test]
fn a_manifest_that_misreads_a_fixed_running_name_is_ignored() {
    let text = String::from_utf8(mpd(&["v"], "").to_vec()).unwrap();
    let running = text
        .replace("/$Number$.m4s", "/$Number$.cmfv")
        .replace("/init.mp4", "/106.m4s");
    let mut rig = Rig::new();
    rig.feed(&MPD, &running.into(), 0);
    let old = rig.old.clone();
    rig.feed(&header("v"), &old, 0);
    assert_eq!(rig.offer(&MPD, &mpd(&["v"], ""), 60_000), Offer::Running);
    assert_eq!(rig.takeover.groupings().count(), 0);
}

#[test]
fn an_open_upload_refuses_a_changed_header_at_once() {
    for id in ["v", "a"] {
        let mut rig = Rig::running(&["v", "a"], 10_000);
        let new = rig.new.clone();
        let (upload, _) = rig.begin(id, Continues, 12_000);
        for at in (12_000..60_000).step_by(1000) {
            rig.takeover.received(upload, Some(Continues), ms(at));
            assert_eq!(
                rig.offer(&header("v"), &new, at),
                Offer::Running,
                "{id} {at}"
            );
        }
    }
}

/// A half-open connection of the dead source blocks for `max_silence` after
/// its last byte at most.
#[test]
fn a_dead_connection_blocks_for_max_silence_at_most() {
    let mut rig = Rig::running(&["v", "a"], 10_000);
    let (new, audio) = (rig.new.clone(), rig.audio.clone());
    rig.begin("a", Continues, 12_000);
    rig.begin("v", Continues, 12_000);
    assert_eq!(rig.offer(&header("v"), &new, 31_999), Offer::Running);
    assert_eq!(rig.offer(&header("v"), &new, 32_000), Offer::Taken);
    let successor = rig.post("v", Jumps, 32_100).expect("the new session");
    assert!(
        successor.uploads.is_empty(),
        "the dead one is not carried over"
    );

    let mut rig = Rig::running(&["v"], 10_000);
    rig.begin("v", Continues, 12_000);
    assert_eq!(rig.offer(&MPD, &mpd(&["v", "a"], ""), 13_000), Offer::Taken);
    assert_eq!(
        rig.offer(&header("a"), &audio, 13_000),
        Offer::Wait(ms(32_000))
    );
    assert_eq!(
        rig.offer_since(&header("a"), &audio, 13_000, 32_000),
        Offer::Taken
    );
}

/// The wait by cadence: unknown, long, after one short segment, and of an
/// upload that takes as long as its media.
#[test]
fn the_wait_follows_the_cadence_within_its_bounds() {
    let wait = |uploads: &[(u64, u64, u64)]| {
        let mut rig = Rig::new();
        rig.feed(&MPD, &mpd(&["v"], ""), 0);
        let (old, new) = (rig.old.clone(), rig.new.clone());
        rig.feed(&header("v"), &old, 0);
        for (took, media, fragment) in uploads {
            let (upload, _) = rig.begin("v", Continues, 0);
            rig.takeover.received(upload, Some(Continues), ms(*took));
            rig.takeover.ended(
                upload,
                SegmentMedia::new(
                    Duration::from_millis(*media),
                    Duration::from_millis(*fragment),
                ),
                ms(*took),
            );
        }
        let last = uploads.last().map_or(0, |(took, ..)| *took);
        match rig.offer(&header("v"), &new, last) {
            Offer::Wait(until) => until.as_millis() - last,
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(wait(&[]), 20_000);
    assert_eq!(wait(&[(0, 3000, 3000)]), 9000);
    assert_eq!(wait(&[(0, 10_000, 10_000)]), 20_000);
    assert_eq!(wait(&[(0, 1000, 1000)]), 4000);
    assert_eq!(wait(&[(0, 3000, 3000), (0, 40, 40)]), 9000);
    let short = [
        (0, 3000, 3000),
        (0, 2000, 2000),
        (0, 2000, 2000),
        (0, 2000, 2000),
    ];
    assert_eq!(wait(&short), 6000, "the last three");
    assert_eq!(wait(&[(15_000, 15_000, 2500)]), 7500);
}

#[test]
fn a_repeated_manifest_is_the_running_session_s() {
    let mut rig = Rig::running(&["v", "a"], 10_000);
    let two_periods = String::from_utf8(mpd(&["v", "a"], "").to_vec())
        .unwrap()
        .replace("</Period>", "</Period><Period id=\"2\"></Period>");
    for body in [
        mpd(&["v", "a"], ""),
        mpd(&["a", "v"], ""),
        mpd(
            &["v", "a"],
            "availabilityStartTime=\"2026-12-26T00:00:00Z\"",
        ),
        two_periods.into(),
        Bytes::from_static(b"not an MPD"),
    ] {
        assert_eq!(rig.offer(&MPD, &body, 60_000), Offer::Running);
        assert_eq!(rig.takeover.groupings().count(), 0);
    }
}

/// A header that differs in a time stamp only.
#[test]
fn a_header_is_compared_by_its_tracks() {
    let mut rig = Rig::running(&["v"], 10_000);
    let mut stamped = rig.old.to_vec();
    let mvhd = stamped.windows(4).position(|w| w == b"mvhd").expect("mvhd");
    stamped[mvhd + 15] ^= 1;
    for at in [11_000, 60_000] {
        rig.feed(&header("v"), &stamped.clone().into(), at);
    }
    assert!(rig.post("v", Jumps, 60_100).is_none());
}

/// Tracks added and removed, one header before the MPD.
#[test]
fn a_different_manifest_starts_a_session_with_its_tracks() {
    let mut rig = Rig::running(&["v"], 10_000);
    let (old, audio) = (rig.old.clone(), rig.audio.clone());
    rig.feed(&header("v"), &old, 11_000);
    assert_eq!(rig.offer(&MPD, &mpd(&["v", "a"], ""), 11_000), Offer::Taken);
    assert_eq!(rig.takeover.groupings().count(), 1, "its names are taken");
    assert_eq!(
        rig.offer(&header("a"), &audio, 11_000),
        Offer::Wait(ms(16_000))
    );
    assert_eq!(
        rig.offer_since(&header("a"), &audio, 11_000, 16_000),
        Offer::Taken
    );
    let successor = rig.post("v", Jumps, 16_100).expect("the new session");
    assert_eq!(names(&successor), ["v", "a"]);

    let mut rig = Rig::running(&["v", "a"], 10_000);
    assert_eq!(rig.offer(&MPD, &mpd(&["v"], ""), 60_000), Offer::Taken);
    assert_eq!(rig.offer(&header("v"), &old, 60_000), Offer::Taken);
    let successor = rig.post("v", Jumps, 60_000).expect("the new session");
    assert_eq!(names(&successor), ["v"]);
    assert_eq!(successor.manifest, mpd(&["v"], ""));
}

/// The new source does not wait with the track that was there before.
#[test]
fn a_track_added_while_the_others_already_send() {
    let mut rig = Rig::running(&["v"], 10_000);
    let (old, audio) = (rig.old.clone(), rig.audio.clone());
    assert_eq!(rig.offer(&MPD, &mpd(&["v", "a"], ""), 11_000), Offer::Taken);
    rig.feed(&header("v"), &old, 11_000);
    assert!(matches!(
        rig.offer(&header("a"), &audio, 11_000),
        Offer::Wait(_)
    ));
    rig.post("v", Jumps, 11_100);
    rig.post("v", Continues, 13_100);
    assert_eq!(
        rig.offer_since(&header("a"), &audio, 11_000, 13_200),
        Offer::Wait(ms(16_000))
    );
    assert_eq!(
        rig.offer_since(&header("a"), &audio, 11_000, 16_000),
        Offer::Taken
    );
    assert!(rig.post("v", Continues, 16_100).is_some());
}

/// A track removed: the one that stays sends all the while, in one upload that
/// never ends.
#[test]
fn a_track_removed_while_the_other_already_sends() {
    let mut rig = Rig::running(&["v", "a"], 10_000);
    let old = rig.old.clone();
    assert_eq!(rig.offer(&MPD, &mpd(&["v"], ""), 11_000), Offer::Taken);
    rig.feed(&header("v"), &old, 11_000);
    let (upload, _) = rig.begin("v", Jumps, 11_100);
    for at in (11_500..16_000).step_by(500) {
        assert!(rig.takeover.going_on(upload, ms(at)).is_none(), "{at}");
        rig.takeover.received(upload, Some(Jumps), ms(at));
    }
    let successor = rig.takeover.going_on(upload, ms(16_000));
    let successor = successor.expect("the new session");
    assert_eq!(names(&successor), ["v"]);
    assert_eq!(successor.uploads, [upload]);
    assert!(rig.takeover.going_on(upload, ms(16_100)).is_none());

    let mut rig = Rig::running(&["v"], 10_000);
    assert_eq!(rig.offer(&MPD, &mpd(&["v", "a"], ""), 11_000), Offer::Taken);
    rig.feed(&header("v"), &old, 11_000);
    let (upload, _) = rig.begin("v", Jumps, 11_100);
    assert!(
        rig.takeover.going_on(upload, ms(20_000)).is_none(),
        "the added track has no header yet"
    );
    assert_eq!(rig.takeover.groupings().count(), 1);

    let mut rig = Rig::running(&["v", "a"], 10_000);
    let (upload, _) = rig.begin("v", Continues, 12_000);
    rig.takeover.received(upload, Some(Continues), ms(12_000));
    assert_eq!(rig.offer(&MPD, &mpd(&["v"], ""), 40_000), Offer::Taken);
    assert_eq!(rig.offer(&header("v"), &old, 40_000), Offer::Taken);
    assert!(
        rig.takeover.going_on(upload, ms(40_100)).is_none(),
        "the running source's own upload"
    );
}

/// Two sources in turns on one track: the running one is still there.
#[test]
fn media_of_two_sources_is_not_a_restart() {
    let mut rig = Rig::running(&["v"], 10_000);
    let (old, audio) = (rig.old.clone(), rig.audio.clone());
    assert_eq!(rig.offer(&MPD, &mpd(&["v", "a"], ""), 11_000), Offer::Taken);
    rig.feed(&header("v"), &old, 11_000);
    rig.post("v", Jumps, 11_100);
    rig.post("v", Jumps, 12_000);
    assert_eq!(
        rig.offer_since(&header("a"), &audio, 11_000, 12_100),
        Offer::Running
    );
}

/// Until the last header is up, a segment under an unchanged header plays on
/// in the running session; one that only the new presentation can place
/// starts it.
#[test]
fn segments_before_the_last_header() {
    let mut rig = Rig::running(&["v"], 10_000);
    let (old, audio, new) = (rig.old.clone(), rig.audio.clone(), rig.new.clone());
    assert_eq!(rig.offer(&MPD, &mpd(&["v", "a"], ""), 60_000), Offer::Taken);
    assert_eq!(rig.offer(&header("v"), &old, 60_000), Offer::Taken);
    assert!(rig.post("v", Jumps, 60_100).is_none());
    assert!(rig.post("v", Continues, 62_100).is_none());
    assert_eq!(rig.offer(&header("a"), &audio, 62_200), Offer::Taken);
    assert!(rig.post("v", Continues, 64_100).is_some());

    let mut rig = Rig::running(&["v"], 10_000);
    assert_eq!(rig.offer(&MPD, &mpd(&["v", "a"], ""), 60_000), Offer::Taken);
    assert_eq!(rig.offer(&header("v"), &new, 60_000), Offer::Taken);
    let successor = rig.post("v", Jumps, 60_100).expect("the new session");
    assert_eq!(names(&successor), ["v"]);
}

/// The dead source's last bytes, read after the new one's MPD.
#[test]
fn bytes_still_in_flight_do_not_keep_the_old_session() {
    let mut rig = Rig::running(&["v"], 10_000);
    let audio = rig.audio.clone();
    let (upload, _) = rig.begin("v", Continues, 12_000);
    assert_eq!(rig.offer(&MPD, &mpd(&["v", "a"], ""), 12_500), Offer::Taken);
    rig.takeover.received(upload, Some(Continues), ms(12_600));
    rig.end(upload, 12_700);
    assert_eq!(
        rig.offer(&header("a"), &audio, 12_800),
        Offer::Wait(ms(18_600))
    );
    assert_eq!(
        rig.offer_since(&header("a"), &audio, 12_800, 18_600),
        Offer::Taken
    );
}

/// An upload that still delivers long after is a source that is running.
#[test]
fn a_long_upload_that_goes_on_keeps_the_old_session() {
    let mut rig = Rig::running(&["v"], 10_000);
    let audio = rig.audio.clone();
    let (upload, _) = rig.begin("v", Continues, 12_000);
    assert_eq!(rig.offer(&MPD, &mpd(&["v", "a"], ""), 12_500), Offer::Taken);
    for at in (13_000..20_000).step_by(500) {
        rig.takeover.received(upload, Some(Continues), ms(at));
    }
    assert_eq!(
        rig.offer_since(&header("a"), &audio, 12_600, 20_000),
        Offer::Running
    );
}

/// The old settings, retried late, against the session that replaced them;
/// and a rival header while that one is gathered.
#[test]
fn a_late_retry_does_not_undo_the_new_session() {
    let mut rig = Rig::running(&["v", "a"], 10_000);
    let (old, new, audio) = (rig.old.clone(), rig.new.clone(), rig.audio.clone());
    assert_eq!(rig.offer(&header("v"), &new, 16_000), Offer::Taken);
    assert_eq!(
        rig.offer(&header("v"), &audio, 16_100),
        Offer::Wait(ms(22_000))
    );
    assert!(rig.post("v", Jumps, 16_200).is_some());
    assert!(matches!(
        rig.offer(&header("v"), &old, 17_000),
        Offer::Wait(_)
    ));
    rig.post("v", Continues, 18_200);
    assert_eq!(
        rig.offer_since(&header("v"), &old, 17_000, 18_200),
        Offer::Running
    );
    assert!(rig.post("v", Continues, 20_200).is_none());
}

/// A source that posts its header again, the same, or that starts its media
/// again without: the wait for a rival's header is not shortened.
#[test]
fn a_running_source_that_jumps_is_not_replaced() {
    let mut rig = Rig::running(&["v"], 10_000);
    let (old, new) = (rig.old.clone(), rig.new.clone());
    for at in (10_000..60_000).step_by(2000) {
        assert!(matches!(
            rig.offer(&header("v"), &new, at + 100),
            Offer::Wait(_)
        ));
        if at % 4000 == 0 {
            rig.feed(&header("v"), &old, at + 200);
        }
        assert!(rig.post("v", Jumps, at + 2000).is_none());
        assert!(!rig.takeover.is_open_question());
    }
}

/// The new source's audio upload, before its first fragment is read.
#[test]
fn an_upload_not_yet_told_apart_makes_the_header_wait() {
    let mut rig = Rig::running(&["v", "a"], 10_000);
    let (new, audio) = (rig.new.clone(), rig.audio.clone());
    rig.feed(&header("a"), &audio, 11_000);
    rig.takeover.began(99, "a", ms(11_000));
    rig.takeover.received(99, None, ms(11_000));
    assert!(matches!(
        rig.offer(&header("v"), &new, 11_100),
        Offer::Wait(_)
    ));
    rig.takeover.received(99, Some(Jumps), ms(11_200));
    assert_eq!(
        rig.offer_since(&header("v"), &new, 11_100, 16_000),
        Offer::Taken
    );
}

/// Uploads begun after their header was posted again, none of them read far
/// enough to be told apart when the new session starts.
#[test]
fn an_upload_not_yet_told_apart_goes_on_if_its_header_does() {
    let mut rig = Rig::running(&["v", "a"], 10_000);
    let (old, new, audio) = (rig.old.clone(), rig.new.clone(), rig.audio.clone());
    rig.feed(&header("v"), &old, 11_000);
    rig.takeover.began(98, "v", ms(11_000));
    assert_eq!(rig.offer(&header("v"), &new, 40_000), Offer::Taken);
    assert_eq!(rig.offer(&header("a"), &audio, 40_000), Offer::Taken);
    rig.takeover.began(99, "a", ms(40_100));
    let successor = rig.takeover.segment("v", Some(Jumps), ms(40_200));
    assert_eq!(successor.expect("the new session").uploads, [99]);
}

/// The new session keeps what is known of the cadence.
#[test]
fn the_cadence_outlives_the_session() {
    let mut rig = Rig::running(&["v"], 10_000);
    let (old, new) = (rig.old.clone(), rig.new.clone());
    assert_eq!(rig.offer(&header("v"), &new, 16_000), Offer::Taken);
    let (upload, successor) = rig.begin("v", Jumps, 16_000);
    assert!(successor.is_some());
    rig.takeover
        .ended(upload, SegmentMedia::default(), ms(16_000));
    assert_eq!(
        rig.offer(&header("v"), &old, 16_100),
        Offer::Wait(ms(22_000))
    );
}

/// Sources in turns replace each other no faster than the silence allows.
#[test]
fn replacements_are_bounded() {
    let mut rig = Rig::running(&["v"], 10_000);
    let headers = [rig.new.clone(), rig.old.clone()];
    let mut swaps = 0;
    let mut turn = 0;
    for at in (10_000..70_000).step_by(100) {
        let taken = rig.offer(&header("v"), &headers[turn], at) == Offer::Taken;
        if taken && rig.post("v", Jumps, at).is_some() {
            swaps += 1;
            turn = 1 - turn;
        }
    }
    assert_eq!(swaps, 9, "every six seconds from 16 s on");
}

#[test]
fn an_unreadable_header_is_left_to_the_running_session() {
    let mut rig = Rig::running(&["v"], 10_000);
    let body = Bytes::from_static(b"\0\0\0\x08ftyp");
    assert_eq!(rig.offer(&header("v"), &body, 60_000), Offer::Running);
    assert!(!rig.takeover.is_open_question());
}

/// A header taken for the next presentation keeps it for as long again; the
/// running source's MPD ends a proposal.
#[test]
fn how_long_an_offer_stands() {
    let mut rig = Rig::running(&["v"], 10_000);
    let (new, audio) = (rig.new.clone(), rig.audio.clone());
    assert_eq!(rig.offer(&MPD, &mpd(&["v", "a"], ""), 30_000), Offer::Taken);
    assert_eq!(rig.offer(&header("v"), &new, 45_000), Offer::Taken);
    assert_eq!(rig.offer(&header("a"), &audio, 60_000), Offer::Taken);
    assert!(rig.post("v", Jumps, 79_000).is_some());

    let mut rig = Rig::running(&["v"], 10_000);
    assert_eq!(rig.offer(&MPD, &mpd(&["v", "a"], ""), 11_000), Offer::Taken);
    rig.feed(&MPD, &mpd(&["v"], ""), 11_500);
    assert_eq!(rig.takeover.groupings().count(), 0);
    assert_eq!(rig.offer(&header("a"), &audio, 11_600), Offer::Running);
}

/// Where a segment may start: the decode time decides, whatever the sequence
/// number; and a segment read up to its first `moof` in any pieces.
#[test]
fn the_timeline_of_a_segment() {
    let ts = test_fixtures::read("ts/h264-aac.ts");
    let media = test_harness::collect::media_from_ts(&ts[..]).expect("demux");
    let track = &media.tracks[0];
    let segment = |sequence: u32, time: u64| {
        let data = FragmentTrackData::new(track.spec.track_id, time, &track.samples[..4]);
        build_media_segment(sequence, &[data]).expect("segment")
    };
    let mut session = DashifIngestSession::new(crate::common::ingest_config());
    let init = init("ts/h264-aac.ts", true);
    for (kind, bytes) in [(MPD, &mpd(&["v"], "")), (header("v"), &init)] {
        session
            .feed(IngestObject { kind, bytes }, ms(0))
            .expect("taken");
    }
    const FRAME: u64 = 3600;
    const LENGTH: u64 = 4 * FRAME;
    const START: u64 = 900_000;
    for n in 0..4 {
        let body = segment(u32::MAX - 1, START + n * LENGTH);
        assert_eq!(session.timeline("v", &body), Some(Continues));
        let mut upload = session.begin_segment("v", Some(n), None).expect("begun");
        session
            .push_segment_bytes(&mut upload, &body)
            .expect("pushed");
        assert_eq!(upload.timeline(), Some(Continues));
        session.finish_segment(upload).expect("finished");
    }
    let end = START + 4 * LENGTH;
    for (time, expected) in [
        (end, Continues),
        (end + FRAME, Continues),
        (end + FRAME + 1, Jumps),
        (end - FRAME, Continues),
        (end - LENGTH, Continues),
        (end - 2 * LENGTH, Continues),
        (end - 3 * LENGTH, Jumps),
        (START, Jumps),
        (0, Jumps),
        (end * 9, Jumps),
    ] {
        for sequence in [0, 1, u32::MAX - 1, u32::MAX] {
            let body = segment(sequence, time);
            assert_eq!(session.timeline("v", &body), Some(expected), "{time}");
        }
        let body = segment(1, time);
        let mut start = SegmentStart::default();
        let whole = body.iter().position(|b| start.push(&[*b]));
        let read = &body[..=whole.expect("a moof")];
        assert_eq!(start.bytes(), read);
        assert_eq!(session.timeline("v", read), Some(expected));
        assert_eq!(session.timeline("v", &read[..read.len() - 1]), None);
    }
}

/// The first segment of a session says nothing about one that starts there.
#[test]
fn the_first_segment_is_not_known_again() {
    let mut session = DashifIngestSession::new(crate::common::ingest_config());
    let init = init("ts/h264-aac.ts", true);
    for (kind, bytes) in [(MPD, &mpd(&["v"], "")), (header("v"), &init)] {
        session
            .feed(IngestObject { kind, bytes }, ms(0))
            .expect("taken");
    }
    let ts = test_fixtures::read("ts/h264-aac.ts");
    let media = test_harness::collect::media_from_ts(&ts[..]).expect("demux");
    let track = &media.tracks[0];
    let data = FragmentTrackData::new(track.spec.track_id, 0, &track.samples[..20]);
    let body = build_media_segment(1, &[data]).expect("segment");
    let kind = ObjectKind::Segment {
        representation_id: "v".into(),
        number: Some(1),
        time: None,
    };
    let bytes = &body;
    session
        .feed(IngestObject { kind, bytes }, ms(0))
        .expect("taken");
    assert_eq!(session.timeline("v", &body), Some(Jumps));
}

/// What a changed MPD costs grows with its tracks and no faster, against a
/// running session of as many.
#[test]
fn the_cost_of_a_manifest_is_linear() {
    let grouping = |tracks: usize, init: &str| {
        let set: String = (0..tracks)
            .map(|n| format!("<Representation id=\"t{n}\" bandwidth=\"1\"/>"))
            .collect();
        let text = String::from_utf8(mpd(&["v"], "").to_vec()).unwrap();
        let text = text
            .replace("<Representation id=\"v\" bandwidth=\"1\"/>", &set)
            .replace("init.mp4", init);
        let mut config = crate::common::ingest_config();
        config.mpd_limits = config.mpd_limits.with_max_representations(usize::MAX);
        config.mpd_limits.xml.max_elements = usize::MAX;
        config.mpd_limits.xml.max_bytes = usize::MAX;
        Posted::read(MPD, text.into(), &config)
    };
    test_harness::growth::assert_linear(
        "a changed MPD",
        64,
        |tracks| {
            let mut takeover = Takeover::new(TakeoverTimings::for_profile(Profile::Server));
            takeover.accepted(&grouping(tracks, "init.mp4"), ms(0));
            (takeover, grouping(tracks, "other.mp4"))
        },
        |(mut takeover, changed)| {
            assert_eq!(takeover.offer(&changed, ms(1), ms(1)), Offer::Taken);
            assert_eq!(takeover.offer(&changed, ms(2), ms(2)), Offer::Taken);
            assert_eq!(takeover.groupings().count(), 1);
        },
    );
}

/// An open upload whose track keeps its header goes on in the new session.
#[test]
fn an_open_upload_goes_on_in_the_next_session() {
    let ts = test_fixtures::read("ts/h264-aac.ts");
    let media = test_harness::collect::media_from_ts(&ts[..]).expect("demux");
    let track = &media.tracks[0];
    let session = || {
        let mut session = DashifIngestSession::new(crate::common::ingest_config());
        let body = mpd(&["v"], "");
        let init = init("ts/h264-aac.ts", true);
        for (kind, bytes) in [(MPD, &body), (header("v"), &init)] {
            session
                .feed(IngestObject { kind, bytes }, ms(0))
                .expect("taken");
        }
        session
    };
    let samples = &track.samples[..4];
    let body = build_media_segment(
        1,
        &[FragmentTrackData::new(
            track.spec.track_id,
            track.start_decode_time,
            samples,
        )],
    )
    .expect("segment");
    let (head, tail) = body.split_at(body.len() / 2);

    let (mut first, mut second) = (session(), session());
    let mut upload = first.begin_segment("v", Some(1), None).expect("begun");
    first.push_segment_bytes(&mut upload, head).expect("pushed");
    second.resume_segment(&upload).expect("resumed");
    assert!(second.begin_segment("v", Some(2), None).is_err(), "open");
    second
        .push_segment_bytes(&mut upload, tail)
        .expect("pushed");
    assert_eq!(upload.media().duration, Duration::from_millis(160));
    second.finish_segment(upload).expect("finished");
    let sent = std::iter::from_fn(|| second.poll())
        .filter(|e| matches!(e, media_plane::ingress::SessionEvent::Sample { .. }))
        .count();
    assert_eq!(sent, samples.len());

    let mut empty = DashifIngestSession::new(crate::common::ingest_config());
    let upload = first.begin_segment("v", Some(2), None);
    assert!(upload.is_err(), "the first upload never ended there");
    let mut third = session();
    let upload = third.begin_segment("v", Some(1), None).expect("begun");
    assert!(empty.resume_segment(&upload).is_err(), "no header");
}
