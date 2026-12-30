//! A transport stream that loses its video for a while, from the bytes on
//! the wire to the parts and segments a playlist lists: the demuxer states
//! the last picture before the loss as lasting until the next one, and no
//! part may state that time (RFC 8216bis section 4.4.4.9;
//! `private/specs-verified/hls/ietf/rfc8216bis-low-latency.md`). #5310.

#![cfg(feature = "test-support")]

use std::time::Duration;

use broadcast_core::Profile;
use broadcast_core::stage::{Instant, Stage};
use media_plane::ids::SegmentSeq;
use media_plane::ingress::{ProgramId, SessionEvent};
use media_plane::segmenter::audio::AudioFollower;
use media_plane::segmenter::program::{
    ProgramSegmenter, SegmenterConfig, SegmenterLimits, SegmenterTargets, SiblingTrunks,
    TsHlsIdrFallback,
};
use media_plane::segmenter::subtitle::SubtitleFollower;
use media_plane::trunk::{SegmentCursorItem, Trunk, TrunkConfig, TrunkLimits};
use media_plane::ts_session::TsIngestSession;
use test_harness::collect::{CollectMode, media_from_mp4};
use test_harness::values::nz;
use transmux::TrackSpec;

const TS_PACKET: usize = 188;
const DATAGRAM: usize = 7 * TS_PACKET;
const PES_CLOCK: f64 = 90_000.0;
const TARGET: Duration = Duration::from_secs(2);
const PART_TARGET: Duration = Duration::from_millis(500);
const ANCHOR_WAIT: Duration = Duration::from_millis(1500);
const LOST_FROM_S: f64 = 11.4;
const LOST_TO_S: f64 = 14.57;

fn pid(packet: &[u8]) -> u16 {
    u16::from(packet[1] & 0x1F) << 8 | u16::from(packet[2])
}

fn pcr_secs(packet: &[u8]) -> Option<f64> {
    let has = packet[3] & 0x20 != 0 && packet[4] > 0 && packet[5] & 0x10 != 0;
    has.then(|| {
        let base = u64::from(packet[6]) << 25
            | u64::from(packet[7]) << 17
            | u64::from(packet[8]) << 9
            | u64::from(packet[9]) << 1
            | u64::from(packet[10] >> 7);
        base as f64 / PES_CLOCK
    })
}

/// The stream id and presentation time of the PES packet that starts in
/// `packet`.
fn pes_start(packet: &[u8]) -> Option<(u8, f64)> {
    if packet[1] & 0x40 == 0 {
        return None;
    }
    let at = 4 + if packet[3] & 0x20 != 0 {
        usize::from(packet[4]) + 1
    } else {
        0
    };
    let pes = packet.get(at..at + 14)?;
    if pes[..3] != [0, 0, 1] || pes[7] & 0x80 == 0 {
        return None;
    }
    let b = &pes[9..14];
    let pts = u64::from(b[0] >> 1 & 7) << 30
        | u64::from(b[1]) << 22
        | u64::from(b[2] >> 1) << 15
        | u64::from(b[3]) << 7
        | u64::from(b[4] >> 1);
    Some((pes[3], pts as f64 / PES_CLOCK))
}

fn is_video(stream_id: u8) -> bool {
    stream_id & 0xF0 == 0xE0
}

/// `ts` without the packets of its video between two times of its clock,
/// counted from its first clock reference.
fn without_video(ts: &[u8], from_s: f64, to_s: f64) -> Vec<u8> {
    let video = ts
        .chunks_exact(TS_PACKET)
        .find_map(|p| pes_start(p).filter(|(id, _)| is_video(*id)).map(|_| pid(p)))
        .expect("a video PES");
    let mut first = None;
    let mut now = 0.0;
    let mut out = Vec::with_capacity(ts.len());
    for packet in ts.chunks_exact(TS_PACKET) {
        if let Some(pcr) = pcr_secs(packet) {
            now = pcr - *first.get_or_insert(pcr);
        }
        if pid(packet) != video || now < from_s || now >= to_s {
            out.extend_from_slice(packet);
        }
    }
    out
}

/// When each datagram of `ts` leaves a sender that paces it by the stream's
/// clock references and, where those are missing, by its PES times.
fn sent_at(ts: &[u8]) -> Vec<(f64, &[u8])> {
    let mut clock: Option<f64> = None;
    let mut first = None;
    let mut ahead = std::collections::BTreeMap::new();
    let mut out = Vec::new();
    for datagram in ts.chunks(DATAGRAM) {
        for packet in datagram.chunks_exact(TS_PACKET) {
            if let Some(pcr) = pcr_secs(packet) {
                clock = Some(clock.map_or(pcr, |c: f64| c.max(pcr)));
                first.get_or_insert(pcr);
            }
            if let (Some((_, pts)), Some(c)) = (pes_start(packet), clock) {
                let lead = *ahead.entry(pid(packet)).or_insert(pts - c);
                clock = Some(c.max(pts - lead));
            }
        }
        let at = clock.zip(first).map_or(0.0, |(c, f)| c - f);
        out.push((at, datagram));
    }
    out
}

struct NoSiblings;

impl SiblingTrunks for NoSiblings {
    fn build_audio_followers(
        &self,
        _: &Trunk,
        _: &[(usize, TrackSpec)],
        _: Duration,
        _: Duration,
        _: Instant,
    ) -> Vec<AudioFollower> {
        Vec::new()
    }

    fn build_subtitle_followers(
        &self,
        _: &Trunk,
        _: &[TrackSpec],
        _: Instant,
    ) -> Vec<SubtitleFollower> {
        Vec::new()
    }
}

fn config(live: bool, part_target: Duration) -> SegmenterConfig {
    let limits = SegmenterLimits::for_profile(Profile::Server).with_anchor_wait(ANCHOR_WAIT);
    let targets = SegmenterTargets {
        target_duration: TARGET,
        part_target,
        window_segments_cap: nz(64),
        ts_idr_fallback: TsHlsIdrFallback::Never(media_plane::segmenter::program::IdrWaitBound {
            targets: 3,
            floor: Duration::from_secs(10),
        }),
        timeline_jump: Some(transmux::TimelineJumpConfig::for_profile(Profile::Server)),
    };
    SegmenterConfig::new(limits, targets).with_live_multiplex(live)
}

struct Part {
    duration: Duration,
    /// When the bytes that completed it were fed, in seconds.
    at: f64,
    /// Samples of the tracks other than the video.
    beside: usize,
}

struct Segment {
    duration: Duration,
    parts: Vec<Part>,
    video_samples: usize,
    /// The longest time a picture in it is written to last.
    longest_picture: Duration,
}

struct Served {
    segments: Vec<Segment>,
    /// The video samples the ingest session handed over.
    video_fed: usize,
}

impl Served {
    fn parts(&self) -> impl Iterator<Item = &Part> {
        self.segments.iter().flat_map(|s| &s.parts)
    }

    fn longest_part(&self) -> Duration {
        self.parts().map(|p| p.duration).max().expect("a part")
    }

    fn total(&self) -> Duration {
        self.segments.iter().map(|s| s.duration).sum()
    }

    fn longest_rounded(&self) -> u64 {
        let rounded = |s: &Segment| (s.duration + Duration::from_millis(500)).as_secs();
        self.segments.iter().map(rounded).max().expect("a segment")
    }
}

/// Feed `ts` to the transport-stream ingest session and segment what it hands
/// over: as a file, all at once on one clock tick, or `live`, each datagram
/// when a sender would send it.
fn serve(ts: &[u8], live: bool) -> Served {
    serve_in_parts(ts, live, PART_TARGET)
}

fn serve_in_parts(ts: &[u8], live: bool, part_target: Duration) -> Served {
    let limits = TrunkLimits::for_profile(Profile::Server)
        .with_timed_capacity(nz(1 << 14))
        .with_segment_capacity(nz(512))
        .with_part_capacity(nz(1 << 12));
    let main = Trunk::new(TrunkConfig::new(limits));
    let writer = main.writer().expect("writer");
    let siblings = NoSiblings;
    let mut session = TsIngestSession::new(media_plane::ts_session::test_support::session_limits(
        test_harness::collect::ts_limits(),
    ));
    let mut cursor = main.subscribe_segments();
    let mut segmenter: Option<ProgramSegmenter> = None;
    let mut video = None;
    let mut video_fed = 0;
    let mut part_at = std::collections::BTreeMap::new();
    let mut now = Instant::ZERO;
    for (at, datagram) in sent_at(ts) {
        if live {
            now = Instant::from_micros((at * 1e6) as u64);
        }
        session.feed(datagram, now).expect("feed");
        while let Some(event) = session.poll() {
            match event {
                SessionEvent::NewProgram { tracks, .. } => {
                    video = tracks
                        .iter()
                        .find(|t| t.config.is_video())
                        .map(|t| t.track_id);
                    writer.set_tracks(tracks);
                }
                SessionEvent::Sample {
                    track_id,
                    retention,
                    sample,
                    ..
                } => {
                    video_fed += usize::from(Some(track_id) == video);
                    writer.publish(track_id, retention, sample);
                }
                _ => {}
            }
        }
        if segmenter.is_none() && video.is_some() {
            segmenter = ProgramSegmenter::try_new_with_siblings(
                &main,
                config(live, part_target),
                &siblings,
                now,
            )
            .0;
        }
        if let Some(segmenter) = &mut segmenter {
            segmenter.pump(ProgramId::new(0), &main, &mut Vec::new(), &siblings, now);
            if let Some(open) = main.open_segment() {
                for part in main.parts_in_segment(open) {
                    let key = (part.segment_number.value(), part.part_index.value());
                    part_at.entry(key).or_insert(at);
                }
            }
        }
    }
    let mut segmenter = segmenter.expect("a programme with video");
    let init = segmenter.init_segment().expect("init");
    segmenter.flush(now);
    let mut segments = Vec::new();
    while let Some(item) = cursor.poll() {
        let SegmentCursorItem::Segment(entry) = item else {
            continue;
        };
        let sequence = entry.sequence_number.value();
        let parts = main
            .parts_in_segment(SegmentSeq::new(sequence))
            .into_iter()
            .map(|p| {
                let held =
                    media_from_mp4(&[&init[..], &p.bytes[..]].concat(), CollectMode::Seekable);
                let count = |video: bool| {
                    let tracks = held.iter().flat_map(|media| &media.tracks);
                    let of = tracks.filter(|t| t.spec.config.is_video() == video);
                    of.map(|t| t.samples.len()).sum()
                };
                (p, count(false))
            })
            .map(|(p, beside)| Part {
                beside,
                duration: p.duration,
                at: part_at
                    .get(&(sequence, p.part_index.value()))
                    .copied()
                    .unwrap_or(f64::MAX),
            })
            .collect();
        let whole = [&init[..], &entry.bytes[..]].concat();
        let (video_samples, longest_picture) = if entry.bytes.is_empty() {
            (0, Duration::ZERO)
        } else {
            let media = media_from_mp4(&whole, CollectMode::Seekable).expect("fMP4");
            let video = media.tracks.iter().find(|t| t.spec.config.is_video());
            let lasts = |t: &test_harness::collect::CollectedTrack| {
                let ticks = t.samples.iter().filter_map(|s| s.timing?.duration()).max();
                Duration::from_secs_f64(
                    f64::from(ticks.unwrap_or(0)) / f64::from(t.spec.timescale.get()),
                )
            };
            (
                video.map_or(0, |t| t.samples.len()),
                video.map_or(Duration::ZERO, lasts),
            )
        };
        segments.push(Segment {
            duration: entry.duration,
            parts,
            video_samples,
            longest_picture,
        });
    }
    Served {
        segments,
        video_fed,
    }
}

fn whole() -> Vec<u8> {
    test_fixtures::read("ts/h264-aac-40s.ts")
}

fn assert_parts_fit(served: &Served, healthy: &Served, what: &str, left_out: usize) {
    assert!(
        served.longest_part() <= PART_TARGET,
        "{what}: a part states {:?}, the part target is {PART_TARGET:?}",
        served.longest_part()
    );
    assert!(
        served.longest_rounded() <= healthy.longest_rounded(),
        "{what}: a segment rounds to {} s, the stream without the loss needs {} s",
        served.longest_rounded(),
        healthy.longest_rounded()
    );
    for (n, segment) in served.segments.iter().enumerate() {
        if segment.parts.is_empty() {
            continue;
        }
        let sum: Duration = segment.parts.iter().map(|p| p.duration).sum();
        let slack = Duration::from_nanos(segment.parts.len() as u64 + 2);
        assert!(
            sum.abs_diff(segment.duration) <= slack,
            "{what}: segment {n} states {:?}, its parts {sum:?}",
            segment.duration
        );
    }
    let frame = Duration::from_millis(125);
    assert!(
        served.total().abs_diff(healthy.total()) <= frame,
        "{what}: the segments state {:?}, those of the stream without the loss {:?}",
        served.total(),
        healthy.total()
    );
    let served_video: usize = served.segments.iter().map(|s| s.video_samples).sum();
    assert!(
        served.video_fed - served_video <= left_out,
        "{what}: {served_video} of the {} pictures the session handed over are served",
        served.video_fed
    );
}

#[test]
fn a_file_that_lost_video_has_no_part_longer_than_the_part_target() {
    let healthy = serve(&whole(), false);
    let lossy = serve(&without_video(&whole(), LOST_FROM_S, LOST_TO_S), false);
    assert_parts_fit(&lossy, &healthy, "file", 1);
    let held = lossy.segments.iter().map(|s| s.longest_picture).max();
    let lost = Duration::from_secs_f64(LOST_TO_S - LOST_FROM_S);
    assert!(
        held >= Some(lost),
        "the last picture before the loss is written to last {held:?}, the video is gone for {lost:?}"
    );
}

#[test]
fn a_live_stream_that_loses_video_goes_on_in_parts_of_sound() {
    let healthy = serve(&whole(), true);
    let lossy = serve(&without_video(&whole(), LOST_FROM_S, LOST_TO_S), true);
    // The demuxer hands the last pictures before the loss on when the next one
    // comes, for time that was served without them.
    assert_parts_fit(&lossy, &healthy, "live", 2);
    let wait = ANCHOR_WAIT.as_secs_f64();
    let meanwhile = lossy
        .parts()
        .filter(|p| p.at > LOST_FROM_S + wait && p.at < LOST_TO_S)
        .count();
    let silent = ((LOST_TO_S - LOST_FROM_S - wait) / PART_TARGET.as_secs_f64()) as usize;
    assert!(
        meanwhile >= silent,
        "{meanwhile} parts came out while the video was missing, {silent} part targets passed"
    );
}

/// A loss of video makes no short segment: the parts cut without video
/// fill the segments to the target, and the video's return ends none (real
/// players stall on the short ones).
#[test]
fn a_loss_of_video_makes_no_short_segment() {
    for live in [false, true] {
        let lossy = serve(&without_video(&whole(), LOST_FROM_S, LOST_TO_S), live);
        let (_last, before) = lossy.segments.split_last().expect("segments");
        assert!(
            before.iter().all(|s| s.duration >= TARGET),
            "live {live}: {:?}",
            lossy
                .segments
                .iter()
                .map(|s| s.duration)
                .collect::<Vec<_>>()
        );
    }
}

/// A recording off air whose every track loses packets: a part that lasts
/// longer than a segment holds no sound (the sound of a loss is in parts of
/// its own; shorter losses beside late sound stay in one part).
#[test]
fn a_damaged_recording_has_no_part_longer_than_a_segment_that_holds_sound() {
    let who = "a_damaged_recording_has_no_part_longer_than_a_segment_that_holds_sound";
    let Some(ts) = test_fixtures::require_bytes("ts/live-channels/arte-8-mb.ts", who) else {
        return;
    };
    let part_target = Duration::from_millis(250);
    for live in [false, true] {
        let served = serve_in_parts(&ts, live, part_target);
        let long = served.parts().filter(|p| p.duration > TARGET);
        let with_sound: Vec<_> = long.filter(|p| p.beside > 0).map(|p| p.duration).collect();
        assert!(
            with_sound.is_empty(),
            "live {live}: parts over the segment target {TARGET:?} that hold sound: {with_sound:?}"
        );
        let shortest = served.segments.iter().map(|s| s.duration).min();
        assert!(
            shortest >= Some(Duration::from_millis(1)),
            "live {live}: a segment states {shortest:?}"
        );
    }
}
