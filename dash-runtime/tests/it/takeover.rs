//! #5224: when a source that started again with other settings replaces the
//! running session, on a simulated clock.

use std::time::Duration;

use broadcast_core::Profile;
use broadcast_core::stage::{Instant, Stage};
use bytes::Bytes;
use dash_runtime::ingest::takeover::{Offer, Successor, Takeover, TakeoverTimings};
use dash_runtime::ingest::{
    DashifIngestSession, IngestObject, ManifestFormat, ObjectKind, SegmentMedia,
};
use transmux::FragmentTrackData;
use transmux::pipeline::{build_init_segment, build_media_segment};

const SEGMENT: Duration = Duration::from_secs(2);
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
/// each every two seconds, posted at once.
struct Rig {
    takeover: Takeover,
    old: Bytes,
    new: Bytes,
    audio: Bytes,
    uploads: u64,
}

impl Rig {
    fn new() -> Rig {
        Rig {
            takeover: Takeover::new(
                crate::common::ingest_config(),
                TakeoverTimings::for_profile(Profile::Server).with_max_silence(MAX_SILENCE),
            ),
            old: init("ts/h264-aac.ts", true),
            new: init("ts/hevc/main.ts", true),
            audio: init("ts/h264-aac.ts", false),
            uploads: 0,
        }
    }

    fn header_of(&self, id: &str) -> Bytes {
        if id == "a" {
            self.audio.clone()
        } else {
            self.old.clone()
        }
    }

    fn running(ids: &[&str], until_ms: u64) -> Rig {
        let mut rig = Rig::new();
        rig.feed(&MPD, &mpd(ids, ""), 0);
        for id in ids {
            let body = rig.header_of(id);
            rig.feed(&header(id), &body, 0);
        }
        let mut at = 0;
        while at <= until_ms {
            for id in ids {
                rig.post(id, at);
            }
            at += 2000;
        }
        rig
    }

    fn feed(&mut self, kind: &ObjectKind, body: &Bytes, at: u64) {
        assert_eq!(self.offer(kind, body, at), Offer::Running);
        self.takeover.accepted(kind, body, ms(at));
    }

    fn offer(&mut self, kind: &ObjectKind, body: &Bytes, at: u64) -> Offer {
        self.offer_since(kind, body, at, at)
    }

    fn offer_since(&mut self, kind: &ObjectKind, body: &Bytes, since: u64, at: u64) -> Offer {
        self.takeover
            .offer(kind, body, ms(since), ms(at))
            .expect("a readable object")
    }

    fn begin(&mut self, id: &str, at: u64) -> (u64, Option<Successor>) {
        let successor = self.takeover.segment(id, ms(at));
        self.uploads += 1;
        self.takeover.began(self.uploads, id, ms(at));
        (self.uploads, successor)
    }

    fn end(&mut self, upload: u64, at: u64) {
        self.takeover
            .ended(upload, SegmentMedia::new(SEGMENT, SEGMENT), ms(at));
    }

    fn post(&mut self, id: &str, at: u64) -> Option<Successor> {
        let (upload, successor) = self.begin(id, at);
        self.end(upload, at);
        successor
    }
}

fn names(successor: &Successor) -> Vec<&str> {
    successor
        .headers
        .iter()
        .map(|(id, _)| id.as_str())
        .collect()
}

/// The other track goes on under its unchanged header meanwhile.
#[test]
fn a_changed_header_is_taken_once_its_track_missed_three_segments() {
    let mut rig = Rig::running(&["v", "a"], 10_000);
    let new = rig.new.clone();
    assert_eq!(
        rig.offer(&header("v"), &new, 11_000),
        Offer::Wait(ms(16_000))
    );
    rig.post("a", 12_000);
    rig.post("a", 14_000);
    assert_eq!(
        rig.offer_since(&header("v"), &new, 11_000, 15_999),
        Offer::Wait(ms(16_000))
    );
    assert_eq!(
        rig.offer_since(&header("v"), &new, 11_000, 16_000),
        Offer::Taken
    );
    assert!(
        rig.post("a", 16_100).is_none(),
        "nothing before the first segment"
    );
    let successor = rig.post("v", 16_200).expect("the new session");
    assert_eq!(names(&successor), ["v", "a"]);
    assert_eq!(successor.headers[0].1, new);
    assert_eq!(successor.headers[1].1, rig.audio);
    assert_eq!(successor.unchanged, ["a"]);
    assert!(rig.post("v", 18_000).is_none(), "once");
}

#[test]
fn a_second_source_never_replaces_a_running_one() {
    let mut rig = Rig::running(&["v"], 10_000);
    let (new, audio) = (rig.new.clone(), rig.audio.clone());
    for at in (11_000..40_000).step_by(2000) {
        assert_eq!(rig.offer(&MPD, &mpd(&["v", "a"], ""), at), Offer::Taken);
        for (id, body) in [("v", &new), ("a", &audio)] {
            assert!(matches!(rig.offer(&header(id), body, at), Offer::Wait(_)));
        }
        assert!(rig.post("v", at + 1000).is_none());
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

#[test]
fn an_open_upload_refuses_a_changed_header_at_once() {
    for id in ["v", "a"] {
        let mut rig = Rig::running(&["v", "a"], 10_000);
        let new = rig.new.clone();
        let (upload, _) = rig.begin(id, 12_000);
        for at in (12_000..60_000).step_by(1000) {
            rig.takeover.received(upload, ms(at));
            assert_eq!(
                rig.offer(&header("v"), &new, at),
                Offer::Running,
                "{id} {at}"
            );
        }
    }
}

/// A restarted source's other track, begun while the changed one was still
/// expected, holds the change up only until that upload ends.
#[test]
fn an_upload_begun_after_the_track_fell_silent_does_not_refuse() {
    let mut rig = Rig::running(&["v", "a"], 10_000);
    let new = rig.new.clone();
    let (early, _) = rig.begin("a", 12_000);
    rig.takeover.received(early, ms(20_000));
    assert_eq!(rig.offer(&header("v"), &new, 20_000), Offer::Running);
    rig.end(early, 20_500);
    let (late, _) = rig.begin("a", 21_000);
    rig.takeover.received(late, ms(22_000));
    assert_eq!(rig.offer(&header("v"), &new, 22_000), Offer::Taken);
}

/// A half-open connection of the dead source: no upload blocks for longer than
/// `max_silence` after its last byte.
#[test]
fn a_dead_connection_blocks_for_max_silence_at_most() {
    let mut rig = Rig::running(&["v"], 10_000);
    let (new, audio) = (rig.new.clone(), rig.audio.clone());
    rig.begin("v", 12_000);
    assert_eq!(rig.offer(&header("v"), &new, 31_999), Offer::Running);
    assert_eq!(rig.offer(&header("v"), &new, 32_000), Offer::Taken);

    let mut rig = Rig::running(&["v"], 10_000);
    rig.begin("v", 12_000);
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

/// No segment ever told the cadence: the longest wait applies, and no longer.
#[test]
fn an_unknown_cadence_waits_max_silence() {
    let mut rig = Rig::new();
    rig.feed(&MPD, &mpd(&["v"], ""), 0);
    let (old, new) = (rig.old.clone(), rig.new.clone());
    rig.feed(&header("v"), &old, 0);
    assert_eq!(rig.offer(&header("v"), &new, 1000), Offer::Wait(ms(20_000)));
}

/// One short last segment does not make the track look faster.
#[test]
fn a_short_segment_does_not_shorten_the_wait() {
    let mut rig = Rig::running(&["v"], 10_000);
    let (upload, _) = rig.begin("v", 12_000);
    let short = Duration::from_millis(40);
    rig.takeover
        .ended(upload, SegmentMedia::new(short, short), ms(12_000));
    let new = rig.new.clone();
    assert_eq!(
        rig.offer(&header("v"), &new, 12_100),
        Offer::Wait(ms(18_000))
    );
}

/// An upload that takes as long as its media leaves no gap: its fragments
/// tell the cadence, not the length of the upload.
#[test]
fn a_long_upload_is_timed_by_its_fragments() {
    let mut rig = Rig::new();
    rig.feed(&MPD, &mpd(&["v"], ""), 0);
    let (old, new) = (rig.old.clone(), rig.new.clone());
    rig.feed(&header("v"), &old, 0);
    let (upload, _) = rig.begin("v", 0);
    rig.takeover.received(upload, ms(15_000));
    rig.takeover.ended(
        upload,
        SegmentMedia::new(Duration::from_secs(15), Duration::from_millis(500)),
        ms(15_000),
    );
    assert_eq!(
        rig.offer(&header("v"), &new, 15_100),
        Offer::Wait(ms(16_500))
    );
}

#[test]
fn a_repeated_manifest_is_the_running_session_s() {
    let mut rig = Rig::running(&["v", "a"], 10_000);
    for body in [
        mpd(&["v", "a"], ""),
        mpd(&["a", "v"], ""),
        mpd(
            &["v", "a"],
            "availabilityStartTime=\"2026-12-26T00:00:00Z\"",
        ),
        Bytes::from_static(b"not an MPD"),
    ] {
        assert_eq!(rig.offer(&MPD, &body, 60_000), Offer::Running);
        assert_eq!(rig.takeover.groupings().count(), 0);
    }
}

/// Tracks added and removed, the headers in any order, one before the MPD.
#[test]
fn a_different_manifest_starts_a_session_with_its_tracks() {
    let mut rig = Rig::running(&["v"], 10_000);
    let (old, audio) = (rig.old.clone(), rig.audio.clone());
    assert_eq!(rig.offer(&header("v"), &old, 11_000), Offer::Running);
    rig.takeover.accepted(&header("v"), &old, ms(11_000));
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
    let successor = rig.post("v", 16_100).expect("the new session");
    assert_eq!(names(&successor), ["v", "a"]);

    let mut rig = Rig::running(&["v", "a"], 10_000);
    assert_eq!(rig.offer(&MPD, &mpd(&["v"], ""), 60_000), Offer::Taken);
    assert_eq!(rig.offer(&header("v"), &old, 60_000), Offer::Taken);
    let successor = rig.post("v", 60_000).expect("the new session");
    assert_eq!(names(&successor), ["v"]);
    assert_eq!(successor.manifest, mpd(&["v"], ""));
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
    assert!(rig.post("v", 60_100).is_none());
    assert_eq!(rig.offer(&header("a"), &audio, 60_200), Offer::Taken);
    assert!(rig.post("v", 62_100).is_some());

    let mut rig = Rig::running(&["v"], 10_000);
    assert_eq!(rig.offer(&MPD, &mpd(&["v", "a"], ""), 60_000), Offer::Taken);
    assert_eq!(rig.offer(&header("v"), &new, 60_000), Offer::Taken);
    let successor = rig.post("v", 60_100).expect("the new session");
    assert_eq!(names(&successor), ["v"]);
}

/// The dead source's last bytes, read after the new one's MPD.
#[test]
fn bytes_still_in_flight_do_not_keep_the_old_session() {
    let mut rig = Rig::running(&["v"], 10_000);
    let audio = rig.audio.clone();
    let (upload, _) = rig.begin("v", 12_000);
    assert_eq!(rig.offer(&MPD, &mpd(&["v", "a"], ""), 12_500), Offer::Taken);
    rig.takeover.received(upload, ms(12_600));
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
    let (upload, _) = rig.begin("v", 12_000);
    assert_eq!(rig.offer(&MPD, &mpd(&["v", "a"], ""), 12_500), Offer::Taken);
    for at in (13_000..20_000).step_by(500) {
        rig.takeover.received(upload, ms(at));
    }
    assert_eq!(
        rig.offer_since(&header("a"), &audio, 12_600, 20_000),
        Offer::Running
    );
}

/// The dead source retries its old header and MPD while the new one starts,
/// and after.
#[test]
fn a_late_retry_does_not_undo_the_new_session() {
    let mut rig = Rig::running(&["v", "a"], 10_000);
    let (old, new) = (rig.old.clone(), rig.new.clone());
    assert_eq!(rig.offer(&header("v"), &new, 16_000), Offer::Taken);
    assert!(matches!(
        rig.offer(&header("v"), &old, 16_100),
        Offer::Wait(_)
    ));
    assert_eq!(
        rig.offer(&MPD, &mpd(&["v", "a"], ""), 16_100),
        Offer::Running
    );
    let successor = rig.post("v", 16_200).expect("the new session");
    assert_eq!(successor.headers[0].1, new);
    assert_eq!(
        rig.offer_since(&header("v"), &old, 16_100, 16_200),
        Offer::Running
    );
    assert!(matches!(
        rig.offer(&header("v"), &old, 17_000),
        Offer::Wait(_)
    ));
    rig.post("v", 18_200);
    assert_eq!(
        rig.offer_since(&header("v"), &old, 17_000, 18_200),
        Offer::Running
    );
    assert!(rig.post("v", 20_200).is_none());

    let mut rig = Rig::running(&["v", "a"], 10_000);
    assert_eq!(rig.offer(&MPD, &mpd(&["v"], ""), 60_000), Offer::Taken);
    assert_eq!(
        rig.offer(&MPD, &mpd(&["v", "a"], ""), 60_000),
        Offer::Running
    );
    assert_eq!(rig.offer(&header("v"), &old, 60_000), Offer::Taken);
    assert!(rig.post("v", 60_100).is_some());
    assert_eq!(rig.offer(&MPD, &mpd(&["v", "a"], ""), 60_200), Offer::Taken);
    rig.post("v", 62_100);
    let audio = rig.audio.clone();
    assert_eq!(
        rig.offer_since(&header("a"), &audio, 60_200, 62_100),
        Offer::Running
    );
}

/// An MPD or a header nobody follows up, posted while the source had an
/// outage: the source goes on when it is back.
#[test]
fn an_offer_nobody_follows_up_changes_nothing() {
    let mut rig = Rig::running(&["v"], 10_000);
    assert_eq!(rig.offer(&MPD, &mpd(&["v", "a"], ""), 30_000), Offer::Taken);
    for at in (31_000..60_000).step_by(2000) {
        assert!(rig.post("v", at).is_none());
    }
    assert_eq!(rig.takeover.groupings().count(), 0, "forgotten");

    let (old, new) = (rig.old.clone(), rig.new.clone());
    assert_eq!(rig.offer(&header("v"), &new, 70_000), Offer::Taken);
    assert_eq!(rig.offer(&header("v"), &old, 90_000), Offer::Taken);
    assert!(rig.post("v", 90_000).is_none());
}

#[test]
fn an_unreadable_header_is_refused() {
    let mut rig = Rig::running(&["v"], 10_000);
    let body = Bytes::from_static(b"\0\0\0\x08ftyp");
    assert!(
        rig.takeover
            .offer(&header("v"), &body, ms(60_000), ms(60_000))
            .is_err()
    );
    assert!(rig.post("v", 60_100).is_none());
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
