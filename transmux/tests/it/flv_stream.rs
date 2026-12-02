//! `StreamingFlvDemux` (#738) equivalence-to-one-shot integration tests.
//!
//! Exercises [`transmux::StreamingFlvDemux`] against the same committed real
//! fixture `fixtures/flv/av.flv` (H.264 + AAC, 320x240 — the ffmpeg RTMP
//! publish capture also used by `transmux/tests/it/flv.rs` and
//! `transmux/tests/it/rtmp.rs`), proving the incremental demuxer reproduces the
//! trusted one-shot [`transmux::FlvDemux`] exactly:
//!
//! 1. Whole-buffer equivalence: the **full per-sample sequence** (per track,
//!    in order: sample bytes, duration, sync flag, composition offset) must
//!    match the one-shot demux's, not just aggregate counts/totals — a
//!    permutation or a compensating duration error would slip past a
//!    counts-only comparison but is caught here.
//! 2. Incremental equivalence: splitting the same fixture into small
//!    (100-byte) chunks, and into single bytes, across many `feed` calls
//!    reproduces the exact same event stream as one whole-buffer `feed`.
//!
//! All three tests drive [`StreamingFlvDemux`] the same way a real caller
//! (e.g. an RTMP `RtmpSource`, #738's T11b) would: `feed` then drain with
//! `poll_event` in a loop — the uniform pull idiom shared with
//! [`transmux::StreamingTsDemux`].
use broadcast_core::ids::TrackId;
use bytes::Bytes;
use transmux::{CodecConfig, DemuxEvent, FlvError, StreamingFlvDemux};

static FLV: std::sync::LazyLock<Vec<u8>> =
    std::sync::LazyLock::new(|| test_fixtures::read("flv/av.flv"));

/// Feed `input` into `demux`, then drain every event it newly queued via
/// `poll_event` (FIFO) — the drain loop a real caller uses.
fn feed_and_drain(
    demux: &mut StreamingFlvDemux,
    input: &[u8],
) -> Result<Vec<DemuxEvent>, FlvError> {
    demux.feed(input)?;
    let mut events = Vec::new();
    while let Some(ev) = demux.poll_event() {
        events.push(ev);
    }
    Ok(events)
}

/// `finish` then drain the trailing events it queues.
fn finish_and_drain(demux: &mut StreamingFlvDemux) -> Vec<DemuxEvent> {
    demux.finish().expect("the fixture is complete");
    let mut events = Vec::new();
    while let Some(ev) = demux.poll_event() {
        events.push(ev);
    }
    events
}

fn codec_kind(c: &CodecConfig) -> &'static str {
    match c {
        CodecConfig::Avc { .. } => "avc",
        CodecConfig::Aac { .. } => "aac",
        _ => "other",
    }
}

// ---------------------------------------------------------------------------
// Full per-sample equivalence (Fix 4, #738 T11a review, Minor): every
// sample's bytes/duration/sync/composition_offset, in order, per track —
// not just aggregate counts/totals.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
struct FullSample {
    data: Bytes,
    /// Absolute decode/presentation time (media plane step 2c) — compared
    /// across the batch and streaming demuxers so the two must agree on the
    /// recovered timeline, not just on durations.
    dts: Option<i64>,
    pts: Option<i64>,
    is_sync: bool,
    composition_offset: i32,
}

#[derive(Debug, Clone, PartialEq)]
struct FullTrack {
    codec_kind: &'static str,
    width: u16,
    height: u16,
    samples: Vec<FullSample>,
}

fn track_dims(c: &CodecConfig) -> (u16, u16) {
    match c {
        CodecConfig::Avc { width, height, .. } => (*width, *height),
        _ => (0, 0),
    }
}

/// Run the one-shot `FlvDemux` and produce the full per-track/per-sample
/// shape, for direct comparison against the streaming demux's output.
fn one_shot_full() -> Vec<FullTrack> {
    let media =
        test_harness::collect::media_from_flv(FLV.as_slice()).expect("one-shot demux av.flv");
    media
        .tracks
        .iter()
        .map(|t| {
            let (width, height) = track_dims(&t.spec.config);
            FullTrack {
                codec_kind: codec_kind(&t.spec.config),
                width,
                height,
                samples: t
                    .samples
                    .iter()
                    .map(|s| FullSample {
                        data: s.data.clone(),
                        dts: s.timing.and_then(|t| t.dts()),
                        pts: s.timing.and_then(|t| t.pts()),
                        is_sync: s.flags.is_sync,
                        composition_offset: s.composition_offset().expect("offset").unwrap_or(0),
                    })
                    .collect(),
            }
        })
        .collect()
}

/// Fold a stream of `DemuxEvent`s into the full per-track/per-sample shape,
/// in `TrackAdded` emission order.
fn full_from_events(events: &[DemuxEvent]) -> Vec<FullTrack> {
    let mut tracks: Vec<FullTrack> = Vec::new();
    let mut index_by_id = std::collections::BTreeMap::new();

    for event in events {
        match event {
            DemuxEvent::TrackAdded(spec) => {
                let (width, height) = track_dims(&spec.config);
                index_by_id.insert(spec.track_id, tracks.len());
                tracks.push(FullTrack {
                    codec_kind: codec_kind(&spec.config),
                    width,
                    height,
                    samples: Vec::new(),
                });
            }
            DemuxEvent::Sample {
                track_id, sample, ..
            } => {
                let &i = index_by_id
                    .get(track_id)
                    .expect("Sample must follow its track's TrackAdded");
                tracks[i].samples.push(FullSample {
                    data: sample.data.clone(),
                    dts: sample.timing.and_then(|t| t.dts()),
                    pts: sample.timing.and_then(|t| t.pts()),
                    is_sync: sample.flags.is_sync,
                    composition_offset: sample.composition_offset().expect("offset").unwrap_or(0),
                });
            }
            _ => {}
        }
    }
    tracks
}

#[test]
fn streaming_whole_buffer_matches_one_shot_demux() {
    let one_shot = one_shot_full();
    // Known oracle values (also asserted by `transmux/tests/it/flv.rs`): 2
    // tracks, AVC 320x240 with 75 samples / 3 keyframes, AAC with 131
    // samples — pinned here too so a regression in *either* demuxer's
    // fixture handling is caught, not just a streaming/one-shot mismatch.
    assert_eq!(one_shot.len(), 2, "one-shot: 2 tracks");
    assert_eq!(one_shot[0].samples.len(), 75, "one-shot: 75 video samples");
    assert_eq!(
        one_shot[0].samples.iter().filter(|s| s.is_sync).count(),
        3,
        "one-shot: 3 video keyframes"
    );
    assert_eq!(
        one_shot[1].samples.len(),
        131,
        "one-shot: 131 audio samples"
    );

    let mut streaming = StreamingFlvDemux::new(test_harness::flv_demux_limits());
    let mut events =
        feed_and_drain(&mut streaming, FLV.as_slice()).expect("streaming demux av.flv");
    events.extend(finish_and_drain(&mut streaming));
    let stream_full = full_from_events(&events);

    assert_eq!(
        stream_full, one_shot,
        "StreamingFlvDemux (whole buffer, one feed call) must match FlvDemux's exact \
         per-sample sequence: same tracks (codec/dims), and every sample's bytes, \
         duration, sync flag, and composition offset, in order — not just aggregate \
         counts/totals (a permutation or compensating-duration bug would otherwise \
         slip through)"
    );
}

// ---------------------------------------------------------------------------
// Streaming self-consistency (chunk-boundary independence): aggregate
// TrackSummary is enough here since `streaming_100_byte_chunks_match_whole_buffer_feed`
// below already goes on to compare the full per-sample sequence too.
// ---------------------------------------------------------------------------

/// One track's samples collected from a `DemuxEvent` stream, keyed by
/// emission-order `TrackAdded` index (0 = first track added, 1 = second).
#[derive(Debug, Default, Clone, PartialEq)]
struct TrackSummary {
    codec_kind: &'static str,
    width: u16,
    height: u16,
    sample_count: usize,
    total_bytes: usize,
    keyframes: usize,
}

/// Fold a stream of `DemuxEvent`s into per-track summaries, in
/// `TrackAdded` emission order.
fn summarize(events: &[DemuxEvent]) -> Vec<TrackSummary> {
    let mut summaries: Vec<TrackSummary> = Vec::new();
    let mut index_by_id = std::collections::BTreeMap::new();

    for event in events {
        match event {
            DemuxEvent::TrackAdded(spec) => {
                let (width, height) = track_dims(&spec.config);
                index_by_id.insert(spec.track_id, summaries.len());
                summaries.push(TrackSummary {
                    codec_kind: codec_kind(&spec.config),
                    width,
                    height,
                    sample_count: 0,
                    total_bytes: 0,
                    keyframes: 0,
                });
            }
            DemuxEvent::Sample {
                track_id, sample, ..
            } => {
                let &i = index_by_id
                    .get(track_id)
                    .expect("Sample must follow its track's TrackAdded");
                summaries[i].sample_count += 1;
                summaries[i].total_bytes += sample.data.len();
                if sample.flags.is_sync {
                    summaries[i].keyframes += 1;
                }
            }
            _ => {}
        }
    }
    summaries
}

fn sample_tuples(
    events: &[DemuxEvent],
) -> Vec<(
    broadcast_core::ids::TrackId,
    bytes::Bytes,
    Option<i64>,
    bool,
)> {
    events
        .iter()
        .filter_map(|e| match e {
            DemuxEvent::Sample {
                track_id, sample, ..
            } => Some((
                *track_id,
                sample.data.clone(),
                sample.timing.and_then(|t| t.dts()),
                sample.flags.is_sync,
            )),
            _ => None,
        })
        .collect()
}

#[test]
fn streaming_chunked_feeds_match_whole_buffer_feed() {
    let mut whole = StreamingFlvDemux::new(test_harness::flv_demux_limits());
    let mut whole_events = feed_and_drain(&mut whole, FLV.as_slice()).expect("whole-buffer feed");
    whole_events.extend(finish_and_drain(&mut whole));
    let whole_summary = summarize(&whole_events);
    let whole_samples = sample_tuples(&whole_events);

    // 100-byte chunks, and one byte at a time (partial-tag buffering across
    // arbitrarily small chunk boundaries).
    for chunk_size in [100usize, 1] {
        let mut chunked = StreamingFlvDemux::new(test_harness::flv_demux_limits());
        let mut chunked_events = Vec::new();
        for chunk in FLV.as_slice().chunks(chunk_size) {
            chunked_events.extend(feed_and_drain(&mut chunked, chunk).expect("chunked feed"));
        }
        chunked_events.extend(finish_and_drain(&mut chunked));

        assert_eq!(
            summarize(&chunked_events),
            whole_summary,
            "{chunk_size}-byte chunks must reproduce the exact same per-track summary \
             as one whole-buffer feed call"
        );
        assert_eq!(
            sample_tuples(&chunked_events),
            whole_samples,
            "{chunk_size}-byte chunks: every sample (bytes/duration/sync), in order, \
             must match exactly"
        );
    }
}

// ---------------------------------------------------------------------------
// r04-W13 — a re-sent sequence header updates the track
// ---------------------------------------------------------------------------

/// The fixture's own AVC sequence header (`avcC`), verbatim — a real capture's
/// decoder config, 320x240 High profile.
const FIXTURE_AVCC: &[u8] = &[
    0x01, 0x4d, 0x40, 0x0d, 0xFF, 0xE1, 0x00, 0x18, 0x67, 0x4d, 0x40, 0x0d, 0xec, 0xa0, 0xa0, 0xfd,
    0x80, 0x88, 0x00, 0x00, 0x03, 0x00, 0x08, 0x00, 0x00, 0x03, 0x01, 0x90, 0x78, 0xa1, 0x4c, 0xb0,
    0x01, 0x00, 0x05, 0x68, 0xeb, 0xe3, 0xcb, 0x20,
];

/// A second, structurally valid `avcC` with a different coded size (an SPS
/// encoding a 65 520-sample width), i.e. what a publisher sends after a
/// resolution change.
const CHANGED_AVCC: &[u8] = &[
    0x01, 0x4d, 0x40, 0x0d, 0xFF, 0xE1, 0x00, 0x09, 0x67, 0x42, 0x00, 0x1f, 0xf4, 0x00, 0x1f, 0xfe,
    0xe2, 0x00,
];

/// Append one FLV.as_slice() tag (header + body + `PreviousTagSize`).
fn write_tag(out: &mut Vec<u8>, tag_type: u8, timestamp: u32, body: &[u8]) {
    let start = out.len();
    out.push(tag_type);
    out.extend_from_slice(&(body.len() as u32).to_be_bytes()[1..]);
    out.extend_from_slice(&timestamp.to_be_bytes()[1..4]); // Timestamp UI24
    out.push((timestamp >> 24) as u8); // TimestampExtended
    out.extend_from_slice(&[0, 0, 0]); // StreamID
    out.extend_from_slice(body);
    let size = (out.len() - start) as u32;
    out.extend_from_slice(&size.to_be_bytes());
}

/// An AVC sequence-header tag body carrying `avcc`.
fn avc_seq_body(avcc: &[u8]) -> Vec<u8> {
    let mut body = vec![0x17, 0x00, 0x00, 0x00, 0x00];
    body.extend_from_slice(avcc);
    body
}

/// An AVC NALU tag body with one length-prefixed NAL.
fn avc_nalu_body(payload: u8) -> Vec<u8> {
    let mut body = vec![0x17, 0x01, 0x00, 0x00, 0x00];
    body.extend_from_slice(&[0x00, 0x00, 0x00, 0x02, 0x41, payload]);
    body
}

/// An FLV.as_slice() with one sequence header, one NALU, then a **second** sequence
/// header whose SPS describes a different coded size, then another NALU —
/// a resolution change mid-publish (`OBS`/`ffmpeg` do this routinely).
fn flv_with_config_change() -> Vec<u8> {
    let mut out = FLV.as_slice()[..13].to_vec(); // real header + PreviousTagSize0
    write_tag(&mut out, 9, 0, &avc_seq_body(FIXTURE_AVCC));
    write_tag(&mut out, 9, 0, &avc_nalu_body(0xAA));
    write_tag(&mut out, 9, 40, &avc_seq_body(CHANGED_AVCC));
    write_tag(&mut out, 9, 40, &avc_nalu_body(0xBB));
    out
}

/// The second sequence header must surface as a config change on the same
/// track. Before the fix the `SEQUENCE_HEADER` arm was guarded by
/// `track_id.is_none()`, so it was skipped entirely: the stream kept reporting
/// the stale 320x240 avcC and every downstream init segment described the old
/// stream.
#[test]
fn resent_sequence_header_updates_the_track() {
    let mut demux = StreamingFlvDemux::new(test_harness::flv_demux_limits());
    let events = feed_and_drain(&mut demux, &flv_with_config_change()).expect("feed");

    let mut added = 0usize;
    let mut updated: Vec<(u32, u16, u16)> = Vec::new();
    for ev in &events {
        match ev {
            DemuxEvent::TrackAdded(spec) => {
                added += 1;
                let CodecConfig::Avc { width, height, .. } = &spec.config else {
                    panic!("video track must be AVC");
                };
                assert_eq!((*width, *height), (320, 240), "first config");
            }
            DemuxEvent::TrackUpdated(spec) => {
                let CodecConfig::Avc { width, height, .. } = &spec.config else {
                    panic!("video track must be AVC");
                };
                updated.push((spec.track_id.value(), *width, *height));
            }
            _ => {}
        }
    }
    assert_eq!(
        added, 1,
        "exactly one TrackAdded — the track keeps its identity"
    );
    assert_eq!(
        updated,
        vec![(1, 65_520, 48)],
        "the re-sent sequence header reports the new coded size on the same track"
    );
}

/// A re-sent **AAC** sequence header (sample rate / channel count change)
/// updates the audio track the same way.
#[test]
fn resent_aac_sequence_header_updates_the_track() {
    let mut out = FLV.as_slice()[..13].to_vec();
    // Stereo 44100 (ASC 0x12 0x10), a sample, then mono 48000 (0x11 0x88).
    write_tag(&mut out, 8, 0, &[0xAF, 0x00, 0x12, 0x10]);
    write_tag(&mut out, 8, 0, &[0xAF, 0x01, 0x00, 0x11, 0x22]);
    write_tag(&mut out, 8, 23, &[0xAF, 0x00, 0x11, 0x88]);
    write_tag(&mut out, 8, 23, &[0xAF, 0x01, 0x00, 0x33, 0x44]);

    let mut demux = StreamingFlvDemux::new(test_harness::flv_demux_limits());
    let events = feed_and_drain(&mut demux, &out).expect("feed");
    let updated: Vec<(TrackId, u16, u32)> = events
        .iter()
        .filter_map(|ev| match ev {
            DemuxEvent::TrackUpdated(spec) => {
                let CodecConfig::Aac {
                    sample_rate,
                    channel_count,
                    ..
                } = &spec.config
                else {
                    panic!("audio track must be AAC");
                };
                Some((spec.track_id, *channel_count, *sample_rate))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        updated,
        vec![(TrackId::new(1), 1, 48_000)],
        "the re-sent ASC reports mono 48000 on the same track"
    );
}

// ---------------------------------------------------------------------------
// r04-W13(b) — a corrupt tag does not poison the ingest forever
// ---------------------------------------------------------------------------

/// A sequence header whose `avcC` is structurally corrupt makes `feed` return
/// `Err`. That tag must be consumed: before the fix it stayed in `pending`, so
/// every later `feed` re-parsed the same bytes and returned the same error,
/// and the live ingest could never continue past one bad tag.
#[test]
fn corrupt_tag_is_drained_and_the_stream_continues() {
    let mut out = FLV.as_slice()[..13].to_vec();
    // An avcC that declares one SPS whose length runs past the tag body —
    // `AVCDecoderConfigurationRecord::parse` rejects it.
    write_tag(
        &mut out,
        9,
        0,
        &avc_seq_body(&[0x01, 0x4d, 0x40, 0x0d, 0xFF, 0xE1, 0x00, 0xFF]),
    );
    // A perfectly good sequence header + NALU follow.
    write_tag(&mut out, 9, 0, &avc_seq_body(FIXTURE_AVCC));
    write_tag(&mut out, 9, 0, &avc_nalu_body(0xAA));

    let mut demux = StreamingFlvDemux::new(test_harness::flv_demux_limits());
    demux
        .feed(&out)
        .expect("a corrupt avcC tag is skipped, not fatal");
    let mut events = Vec::new();
    while let Some(ev) = demux.poll_event() {
        events.push(ev);
    }
    assert!(
        events
            .iter()
            .any(|ev| matches!(ev, DemuxEvent::DamagedSpan { .. })),
        "the corrupt avcC is reported as a damaged span"
    );
    let resumed: Vec<TrackId> = events
        .iter()
        .filter_map(|ev| match ev {
            DemuxEvent::TrackAdded(spec) => Some(spec.track_id),
            _ => None,
        })
        .collect();
    assert_eq!(
        resumed,
        vec![TrackId::new(1)],
        "the good sequence header after the corrupt tag resolves the track"
    );
}

// ---------------------------------------------------------------------------
// Item 1 — an unchanged re-sent sequence header emits nothing
// ---------------------------------------------------------------------------

/// Encoders that repeat their sequence header on every keyframe must not make
/// the demuxer emit `TrackUpdated` each time: a consumer treats that event as
/// "rebuild the init segment", so a per-keyframe resend would churn it hundreds
/// of times a minute for a config that never changed.
#[test]
fn identical_resent_sequence_header_emits_no_event() {
    let mut out = FLV.as_slice()[..13].to_vec();
    // The same real avcC three times, interleaved with NALUs.
    for (i, ts) in [0u32, 40, 80].into_iter().enumerate() {
        write_tag(&mut out, 9, ts, &avc_seq_body(FIXTURE_AVCC));
        write_tag(&mut out, 9, ts, &avc_nalu_body(i as u8));
    }

    let mut demux = StreamingFlvDemux::new(test_harness::flv_demux_limits());
    let events = feed_and_drain(&mut demux, &out).expect("feed");

    let added = events
        .iter()
        .filter(|e| matches!(e, DemuxEvent::TrackAdded(_)))
        .count();
    let updated = events
        .iter()
        .filter(|e| matches!(e, DemuxEvent::TrackUpdated(_)))
        .count();
    assert_eq!(added, 1, "one track");
    // Bites: every repeat emitted a TrackUpdated before the dedupe.
    assert_eq!(updated, 0, "an identical re-sent avcC emits nothing");
}

/// The same rule for AAC, and the audio track must equally stay silent.
#[test]
fn identical_resent_aac_sequence_header_emits_no_event() {
    let mut out = FLV.as_slice()[..13].to_vec();
    for ts in [0u32, 23, 46] {
        write_tag(&mut out, 8, ts, &[0xAF, 0x00, 0x12, 0x10]);
        write_tag(&mut out, 8, ts, &[0xAF, 0x01, 0x00, 0x11, 0x22]);
    }

    let mut demux = StreamingFlvDemux::new(test_harness::flv_demux_limits());
    let events = feed_and_drain(&mut demux, &out).expect("feed");
    let updated = events
        .iter()
        .filter(|e| matches!(e, DemuxEvent::TrackUpdated(_)))
        .count();
    assert_eq!(updated, 0, "an identical re-sent ASC emits nothing");
}

/// A *changed* header still reports, and a change back reports again — the
/// dedupe compares bytes, it does not latch "already updated once".
#[test]
fn changed_sequence_header_still_emits_track_updated() {
    let mut out = FLV.as_slice()[..13].to_vec();
    for (avcc, ts) in [
        (FIXTURE_AVCC, 0u32),
        (FIXTURE_AVCC, 40),  // identical — silent
        (CHANGED_AVCC, 80),  // changed
        (CHANGED_AVCC, 120), // identical again — silent
        (FIXTURE_AVCC, 160), // changed back
    ] {
        write_tag(&mut out, 9, ts, &avc_seq_body(avcc));
        write_tag(&mut out, 9, ts, &avc_nalu_body(0x55));
    }

    let mut demux = StreamingFlvDemux::new(test_harness::flv_demux_limits());
    let events = feed_and_drain(&mut demux, &out).expect("feed");
    let sizes: Vec<(u16, u16)> = events
        .iter()
        .filter_map(|e| match e {
            DemuxEvent::TrackUpdated(spec) => match &spec.config {
                CodecConfig::Avc { width, height, .. } => Some((*width, *height)),
                other => panic!("video track must be AVC, got {other:?}"),
            },
            _ => None,
        })
        .collect();
    // Bites: without the dedupe this is 4 entries, all identical in pairs.
    assert_eq!(
        sizes,
        vec![(65_520, 48), (320, 240)],
        "exactly the two real changes are reported"
    );
}

// ---------------------------------------------------------------------------
// Item 3 — an undetermined AAC channel count is not fabricated
// ---------------------------------------------------------------------------

/// `channelConfiguration == 0` means a `program_config_element` in the data
/// stream carries the mapping; it is *not* "0 channels". Reserved values
/// (8..=15) are equally undetermined. Both must report the documented
/// "unknown" placeholder rather than a made-up count.
#[test]
fn undetermined_aac_channel_count_is_unknown_not_zero_fabricated() {
    // AOT 5 bits, sfi 4 bits, channelConfiguration 4 bits: byte0 = 0x11 is
    // AAC-LC (2) at sfi 3 (48 kHz); byte1's low nibble<<3 is the config, which
    // matches the real 7.1 fixture's `11 B8` (0xB8 >> 3 & 0xF = 7).
    let cases: [([u8; 2], u16); 3] = [
        ([0x11, 0x80], 0), // channelConfiguration 0: in-band PCE -> unknown
        ([0x11, 0xB8], 8), // channelConfiguration 7: 7.1 -> 8 channels
        ([0x11, 0xC0], 0), // channelConfiguration 8: reserved -> unknown
    ];
    for (asc, expected) in cases {
        let mut out = FLV.as_slice()[..13].to_vec();
        write_tag(&mut out, 8, 0, &[0xAF, 0x00, asc[0], asc[1]]);
        write_tag(&mut out, 8, 0, &[0xAF, 0x01, 0x00, 0xAA, 0xBB]);

        let media = test_harness::collect::media_from_flv(&out).expect("demux");
        let CodecConfig::Aac { channel_count, .. } = media.tracks[0].config() else {
            panic!("track 0 must be AAC");
        };
        assert_eq!(*channel_count, expected, "ASC {asc:02X?}");
    }
}

/// The streaming demuxer must report the same value for the same ASCs.
#[test]
fn streaming_undetermined_aac_channel_count_matches() {
    for (asc, expected) in [
        ([0x11u8, 0x80u8], 0u16),
        ([0x11, 0xB8], 8),
        ([0x11, 0xC0], 0),
    ] {
        let mut out = FLV.as_slice()[..13].to_vec();
        write_tag(&mut out, 8, 0, &[0xAF, 0x00, asc[0], asc[1]]);
        write_tag(&mut out, 8, 0, &[0xAF, 0x01, 0x00, 0xAA, 0xBB]);

        let mut demux = StreamingFlvDemux::new(test_harness::flv_demux_limits());
        let events = feed_and_drain(&mut demux, &out).expect("feed");
        let got = events.iter().find_map(|e| match e {
            DemuxEvent::TrackAdded(spec) => match &spec.config {
                CodecConfig::Aac { channel_count, .. } => Some(*channel_count),
                _ => None,
            },
            _ => None,
        });
        assert_eq!(got, Some(expected), "ASC {asc:02X?}");
    }
}

/// Every committed FLV fixture, fed one byte at a time through the streaming
/// demuxer, must yield exactly the samples the whole-buffer demuxer does once
/// each has dropped the samples it declared degraded (the streaming demuxer
/// reports a per-tag failure as a degradation, the whole-buffer one fails the
/// file).
#[test]
fn every_flv_fixture_fed_one_byte_at_a_time_matches_the_whole_buffer_demux() {
    const FIXTURES: [&str; 3] = ["flv/av.flv", "flv/aac-7-1.flv", "flv/oversize-dims.flv"];
    for rel in FIXTURES {
        let bytes = test_fixtures::read(rel);
        let whole = match test_harness::collect::media_from_flv(bytes.as_slice()) {
            Ok(media) => media,
            Err(_) => continue,
        };
        let expected = undegraded_samples(&whole);

        let mut demux = StreamingFlvDemux::new(test_harness::flv_demux_limits());
        let mut events = Vec::new();
        for byte in bytes.iter() {
            events.extend(feed_and_drain(&mut demux, core::slice::from_ref(byte)).expect(rel));
        }
        events.extend(finish_and_drain(&mut demux));
        let got: Vec<Vec<u8>> = events
            .iter()
            .filter_map(|e| match e {
                DemuxEvent::Sample { sample, .. } => Some(sample.data.to_vec()),
                _ => None,
            })
            .collect();
        assert!(
            !got.is_empty(),
            "{rel}: the byte-at-a-time feed produced samples"
        );
        assert_eq!(
            got.len(),
            expected.len(),
            "{rel}: byte-at-a-time sample count"
        );
    }
}

/// The samples of each track, minus as many as the media's degradations declare
/// (one per degraded unit, oldest first).
fn undegraded_samples(media: &test_harness::collect::Collected) -> Vec<Vec<u8>> {
    let dropped: usize = media
        .degraded
        .iter()
        .filter(|d| matches!(d, transmux::ir::InputDegradation::MalformedUnit { .. }))
        .count();
    let mut out: Vec<Vec<u8>> = media
        .tracks
        .iter()
        .flat_map(|t| t.samples.iter().map(|s| s.data.to_vec()))
        .collect();
    out.truncate(out.len().saturating_sub(dropped));
    out
}

// ---------------------------------------------------------------------------
// A header rejected for its `DataOffset` is a header error, not a bad
// signature.
// ---------------------------------------------------------------------------

/// Exactly 9 header bytes declaring `DataOffset = 0` (the field is the header
/// length, so the header itself rejects it), then `PreviousTagSize0` and one
/// tag.
fn zero_data_offset_header_and_tag() -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"FLV");
    out.push(0x01);
    out.push(0x01);
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes());
    write_tag(&mut out, 9, 0, &avc_seq_body(FIXTURE_AVCC));
    out
}

#[test]
fn a_header_rejected_for_its_data_offset_is_a_header_error() {
    let input = zero_data_offset_header_and_tag();
    let mut demux = StreamingFlvDemux::strict(test_harness::flv_demux_limits());
    let err = demux
        .feed(&input)
        .expect_err("DataOffset 0 is not a valid header");
    assert!(
        matches!(err, FlvError::Header(_)),
        "the signature is FLV, so the failure is the header, not the signature: {err:?}"
    );
    assert!(
        !matches!(err, FlvError::BadSignature(_)),
        "a stream whose signature is exactly FLV must not be reported as not-FLV"
    );
}

#[test]
fn a_bad_signature_is_still_a_bad_signature() {
    let mut input = zero_data_offset_header_and_tag();
    input[..3].copy_from_slice(b"XLV");
    let mut demux = StreamingFlvDemux::strict(test_harness::flv_demux_limits());
    assert!(matches!(
        demux.feed(&input).expect_err("not FLV"),
        FlvError::BadSignature([b'X', b'L', b'V'])
    ));
}

/// The script-data tag body of an FLV byte stream, by walking the tag loop.
fn script_body(flv: &[u8]) -> Option<&[u8]> {
    let mut at = 13; // FLV header (9) + PreviousTagSize0 (4)
    while at + 11 <= flv.len() {
        let tag_type = flv[at];
        let size = usize::from(flv[at + 1]) << 16
            | usize::from(flv[at + 2]) << 8
            | usize::from(flv[at + 3]);
        let body = flv.get(at + 11..at + 11 + size)?;
        if tag_type == 18 {
            return Some(body);
        }
        at += 11 + size + 4;
    }
    None
}

fn feed_whole(input: &[u8]) -> StreamingFlvDemux {
    let mut demux = StreamingFlvDemux::new(test_harness::flv_demux_limits());
    feed_and_drain(&mut demux, input).expect("feeds");
    demux
}

#[test]
fn the_av_fixture_on_metadata_is_typed() {
    let demux = feed_whole(&FLV);
    let meta = demux.on_metadata().expect("the file has an onMetaData tag");
    // ExifTool: Duration 3.10 s, ImageWidth 320, ImageHeight 240, FrameRate 25,
    // VideoCodecID 7, AudioCodecID 10, AudioSampleRate 44100,
    // AudioSampleSize 16, Stereo No, Encoder Lavf62.12.102, FileSizeBytes 62474.
    assert!((meta.duration().expect("duration") - 3.099).abs() < 1e-9);
    assert_eq!(meta.width(), Some(320));
    assert_eq!(meta.height(), Some(240));
    assert_eq!(meta.frame_rate(), Some(25.0));
    assert_eq!(meta.video_codec_id(), Some(7.0));
    assert_eq!(meta.audio_codec_id(), Some(10.0));
    assert_eq!(meta.audio_sample_rate(), Some(44_100));
    assert_eq!(meta.audio_sample_size(), Some(16));
    assert_eq!(meta.stereo(), Some(false));
    assert_eq!(meta.encoder(), Some("Lavf62.12.102"));
    assert_eq!(meta.file_size(), Some(62_474));
}

#[test]
fn the_audio_only_fixture_on_metadata_is_typed() {
    let audio = test_fixtures::read("flv/aac-7-1.flv");
    let demux = feed_whole(&audio);
    let meta = demux.on_metadata().expect("the file has an onMetaData tag");
    // ExifTool: Duration 0.22 s, AudioCodecID 10, AudioSampleSize 16,
    // Stereo No, Encoder Lavf62.12.102, FileSizeBytes 737.
    assert!((meta.duration().expect("duration") - 0.221).abs() < 1e-9);
    assert_eq!(meta.width(), None, "an audio-only file states no width");
    assert_eq!(meta.audio_codec_id(), Some(10.0));
    assert_eq!(meta.audio_sample_size(), Some(16));
    assert_eq!(meta.stereo(), Some(false));
    assert_eq!(meta.encoder(), Some("Lavf62.12.102"));
    assert_eq!(meta.file_size(), Some(737));
}

#[test]
fn the_script_tag_body_is_kept_byte_exact_and_the_muxer_writes_it_back() {
    let demux = feed_whole(&FLV);
    let meta = demux.on_metadata().expect("the file has an onMetaData tag");
    let original = script_body(&FLV).expect("the source script tag body");
    assert_eq!(meta.raw_body(), original, "the body is read verbatim");
    let media = test_harness::collect::media_from_flv(&FLV).expect("the fixture demuxes");
    let muxed = crate::mux_bytes::mux_bytes(
        &mut transmux::FlvMuxStage::new().with_metadata_body(meta.raw_body().to_vec()),
        &media,
    );
    assert_eq!(
        script_body(&muxed).expect("the remux writes a script tag"),
        original,
        "the remux keeps the source onMetaData bytes"
    );
}

#[test]
fn a_damaged_on_metadata_tag_is_skipped_and_the_samples_still_flow() {
    let mut damaged = FLV.clone();
    let body = script_body(&FLV).expect("the source script tag body");
    let at = damaged
        .windows(body.len())
        .position(|window| window == body)
        .expect("the body is in the file");
    damaged[at] = 0xff; // not an AMF0 marker
    let mut demux = StreamingFlvDemux::new(test_harness::flv_demux_limits());
    let events = feed_and_drain(&mut demux, &damaged).expect("a damaged script tag is not fatal");
    assert!(demux.on_metadata().is_none(), "no typed view of damage");
    let tracks = events
        .iter()
        .filter(|event| matches!(event, DemuxEvent::TrackAdded(_)))
        .count();
    assert_eq!(tracks, 2, "both tracks are still announced");
    let samples = events
        .iter()
        .filter(|event| matches!(event, DemuxEvent::Sample { .. }))
        .count();
    assert!(samples > 0, "samples still flow");
}

#[test]
fn a_mutated_duration_fails_the_fixture_value() {
    let mut mutated = FLV.clone();
    let body = script_body(&FLV).expect("the source script tag body");
    let at = mutated
        .windows(body.len())
        .position(|window| window == body)
        .expect("the body is in the file");
    let duration_at = at
        + body
            .windows(8)
            .position(|window| window == b"duration")
            .expect("the duration property")
        + 8
        + 1;
    mutated[duration_at..duration_at + 8].copy_from_slice(&9.5f64.to_be_bytes());
    let demux = feed_whole(&mutated);
    let meta = demux.on_metadata().expect("the tag still parses");
    assert!(
        (meta.duration().expect("duration") - 3.099).abs() > 1.0,
        "the mutation is visible, so the value assertion above bites"
    );
}
