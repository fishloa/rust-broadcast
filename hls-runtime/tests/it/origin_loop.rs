//! Origin <-> client in-process loop (issue #717 slices 2-4).
//!
//! No real IO: a `transmux::ll_hls::LlHlsSegmenter` plays the origin, its
//! `MediaPlaylist`/part/segment bytes are handed to `HlsClient` exactly as a
//! caller's HTTP fetch loop would, and the assertions bite on the client's
//! *behaviour*, not just that it parses without panicking:
//!
//! - it requests the right resources (blocking reload with the correct
//!   `_HLS_msn`/`_HLS_part`, the preload-hinted part prefetched ahead of its
//!   own numbered appearance);
//! - it emits the init segment exactly once, then every sample in the exact
//!   order/bytes the segmenter was fed — a no-op or non-deduping client fails
//!   this;
//! - once a segment's parts have all been individually delivered, its closure
//!   in a later playlist reload produces **zero** new fetch actions (dedup);
//! - a non-LL playlist (no PART tags at all) still plays via the full-segment
//!   fallback path.

use broadcast_core::ids::TrackId;
use broadcast_hls::{
    DecimalSeconds, LowLatencyConfig, MapTag, MediaPlaylist, MediaSegment, OpenSegment, PartSpec,
};
use hls_runtime::client::{Action, HlsClient, Output, ResourceId};
use std::time::Duration;
use test_harness::values::timescale;
use transmux::ll_hls::{LlHlsSegmenter, PartInfo, SegmentInfo};
use transmux::{CodecConfig, Sample, TrackSpec};
use url::Url;

use crate::dummy_avc_config::dummy_avc_config;

const INIT_URL: &str = "http://origin/live/init.mp4";
const PLAYLIST_URL: &str = "http://origin/live/stream.m3u8";
const VID_DUR: u32 = 3000; // 90 kHz / 30 fps

fn video_track() -> TrackSpec {
    TrackSpec::new(
        TrackId::new(1),
        timescale(90_000),
        CodecConfig::Avc {
            config: dummy_avc_config(),
            width: 320,
            height: 240,
        },
    )
}

fn vsample(is_sync: bool, byte: u8) -> Sample {
    // Duration-only synthetic sample (see `glass_to_glass.rs`): the segmenter
    // derives the timeline from `duration`, so dts/pts stay `None`.
    Sample::new(vec![byte; 32], None, None, Some(VID_DUR), is_sync).expect("valid timing")
}

/// Part URI convention: `seg<segment_seq>.<part_index>.m4s`.
fn part_uri(p: &PartInfo) -> String {
    format!("seg{}.{}.m4s", p.segment_seq, p.part_index)
}

/// Segment URI convention: `seg<segment_seq>.m4s`.
fn segment_uri(s: &SegmentInfo) -> String {
    format!("seg{}.m4s", s.segment_seq)
}

/// Resolve a relative playlist URI against the fixed playlist directory
/// (`http://origin/live/`) — matching what `HlsClient` itself resolves
/// relative part/segment/map URIs to, so the origin fixture's lookup keys
/// agree with the `url` field on the client's `Action::FetchResource`.
fn abs_uri(relative: &str) -> String {
    format!("http://origin/live/{relative}")
}

fn part_spec(p: &PartInfo) -> PartSpec {
    PartSpec::new(
        part_uri(p),
        // Test fixture data: every `PartInfo::duration` literal in this
        // file is a small positive constant (issue #1140).
        DecimalSeconds::from_duration(p.duration),
    )
    .with_independent(p.independent)
}

/// Render a full LL-HLS media playlist from whatever the segmenter has
/// produced so far: `closed` segments (each carrying all its parts), an
/// optional trailing `open_parts` (the in-progress segment, segment number
/// `open_seq`), and an optional preload-hint part index right after those.
struct PlaylistBuilder<'a> {
    msn: broadcast_hls::MediaSequence,
    part_target_secs: f64,
    closed: &'a [(SegmentInfo, Vec<PartInfo>)],
    open_seq: Option<u32>,
    open_parts: &'a [PartInfo],
    preload_hint_next_index: Option<u64>,
    endlist: bool,
}

impl PlaylistBuilder<'_> {
    fn build(&self) -> MediaPlaylist {
        let segments: Vec<MediaSegment> = self
            .closed
            .iter()
            .enumerate()
            .map(|(i, (info, parts))| MediaSegment {
                uri: segment_uri(info),
                // Test fixture data: see `part_spec` above.
                duration: DecimalSeconds::from_duration(info.duration),
                discontinuous: false,
                parts: parts.iter().map(part_spec).collect(),
                byte_range: None,
                map: if i == 0 {
                    Some(
                        MapTag {
                            uri: INIT_URL.to_string(),
                            byte_range: None,
                            extra_attrs: vec![],
                        }
                        .into(),
                    )
                } else {
                    None
                },
                ..Default::default()
            })
            .collect();
        // EXT-X-MAP carries forward: stamp every segment after the first with
        // the same map (mirrors `MediaPlaylist::parse`'s carry-forward view).
        let mut segments = segments;
        for i in 1..segments.len() {
            if segments[i].map.is_none() {
                segments[i].map = segments[i - 1].map.clone();
            }
        }

        let open_segment = self
            .open_seq
            .map(|_| OpenSegment::new(self.open_parts.iter().map(part_spec).collect()));

        let preload_hint_part = self.preload_hint_next_index.map(|idx| {
            let seq = self.open_seq.unwrap_or(self.closed.len() as u32 + 1);
            format!("seg{seq}.{idx}.m4s")
        });

        MediaPlaylist {
            version: 9,
            target_duration: 1,
            msn: self.msn,
            discontinuity_sequence: 0,
            segments,
            open_segment,
            endlist: self.endlist,
            extra_tags: vec![],
            low_latency: Some({
                let mut cfg = LowLatencyConfig::default()
                    // Test fixture data: `part_target_secs` is a small positive
                    // constant in every case this file builds (issue #1140).
                    .with_part_target(
                        DecimalSeconds::new(self.part_target_secs)
                            .expect("fixture part_target_secs is finite, >= 0"),
                    )
                    .with_part_hold_back(
                        DecimalSeconds::new(3.0 * self.part_target_secs)
                            .expect("fixture part_target_secs is finite, >= 0"),
                    );
                cfg.preload_hint_part = preload_hint_part;
                cfg
            }),
            iframes_only: false,
            rendition_reports: vec![],
            skip: None,
            ..Default::default()
        }
    }
}

/// A tiny in-process "HTTP" fixture: resolves a resource id/URL to bytes.
struct Origin {
    init_bytes: Vec<u8>,
    parts_by_uri: std::collections::HashMap<String, Vec<u8>>,
    segments_by_uri: std::collections::HashMap<String, Vec<u8>>,
}

impl Origin {
    fn fetch(&self, action: &Action) -> Option<(ResourceId, Vec<u8>)> {
        match action {
            Action::FetchResource { id, url, .. } => {
                let bytes = if *id == ResourceId::Init {
                    self.init_bytes.clone()
                } else if let Some(b) = self.parts_by_uri.get(url.as_str()) {
                    b.clone()
                } else {
                    self.segments_by_uri.get(url.as_str()).cloned()?
                };
                Some((*id, bytes))
            }
            _ => None,
        }
    }
}

/// Drain every currently-pending `Action`, returning them (does not perform
/// any IO/feeding — a test helper to inspect what the client asked for).
fn drain_actions(client: &mut HlsClient) -> Vec<Action> {
    let mut out = Vec::new();
    while let Some(a) = client.poll() {
        out.push(a);
    }
    out
}

fn drain_outputs(client: &mut HlsClient) -> Vec<Output> {
    let mut out = Vec::new();
    while let Some(o) = client.next_output() {
        out.push(o);
    }
    out
}

#[test]
fn origin_client_loop_blocking_reload_prefetch_dedup_and_ordered_output() {
    // --- Build the origin: one closed segment (3 parts) + an open second
    // segment with 1 known part and a preload hint for its next (not-yet-
    // available) part. ---
    let mut seg = LlHlsSegmenter::with_part_target(
        vec![video_track()],
        timescale(1000),
        Duration::from_secs(1),
        Duration::from_millis(334),
        test_harness::pending_limits(),
    )
    .unwrap();
    let mut fed_samples: Vec<Sample> = Vec::new();
    for i in 0..30u8 {
        let s = vsample(i == 0, i);
        fed_samples.push(s.clone());
        seg.push(TrackId::new(1), s).unwrap();
    }
    // Keyframe past target closes segment 1 (3 parts @ ~334ms).
    let s = vsample(true, 200);
    fed_samples.push(s.clone());
    seg.push(TrackId::new(1), s).unwrap();
    // Exactly 10 more samples: together with the keyframe above that's 11
    // samples since the last part flush, which (at 334ms/30060-tick parts)
    // crosses the part-target boundary with zero remainder — segment 2's
    // first part closes cleanly with no unflushed tail left buffered inside
    // the segmenter (every pushed sample ends up in a fetchable part).
    for i in 0..10u8 {
        let s = vsample(false, 100 + i);
        fed_samples.push(s.clone());
        seg.push(TrackId::new(1), s).unwrap();
    }
    // 11 more (again exactly hitting the part-target boundary with zero
    // remainder): this becomes segment 2's *second* part. The playlist built
    // below only numbers part 0 as a known `EXT-X-PART` and merely
    // preload-hints part 1's URI — but the origin fixture already has part
    // 1's bytes ready, exactly as a real server's preload-hint GET would
    // block until the part exists, then return it.
    for i in 0..11u8 {
        let s = vsample(false, 120 + i);
        fed_samples.push(s.clone());
        seg.push(TrackId::new(1), s).unwrap();
    }
    let init_bytes = seg.init_segment().unwrap();
    let part_target_secs = seg.part_target().as_secs_f64();

    let mut ready_parts = seg.take_ready_parts();
    let ready_segments = seg.take_ready_segments();
    assert_eq!(ready_segments.len(), 1, "segment 1 must have closed");
    assert!(
        ready_parts.iter().any(|p| p.segment_seq == 2),
        "segment 2 must have an open part"
    );

    let seg1_parts: Vec<PartInfo> = ready_parts
        .iter()
        .filter(|p| p.segment_seq == 1)
        .cloned()
        .collect();
    let seg2_all_parts: Vec<PartInfo> = ready_parts
        .iter()
        .filter(|p| p.segment_seq == 2)
        .cloned()
        .collect();
    assert_eq!(seg1_parts.len(), 3);
    assert_eq!(seg2_all_parts.len(), 2, "segment 2 has parts 0 and 1 ready");
    // Only part 0 is "known" (numbered) in playlist #1 — part 1 is reachable
    // only via the preload hint at this point.
    let seg2_known_parts: Vec<PartInfo> = seg2_all_parts
        .iter()
        .filter(|p| p.part_index == broadcast_hls::PartIndex::ZERO)
        .cloned()
        .collect();
    assert_eq!(seg2_known_parts.len(), 1);

    // --- Build the origin's playlist #1: segment 1 closed, segment 2 open
    // with its 1 known part + a preload hint for part index 1. ---
    let closed = vec![(ready_segments[0].clone(), seg1_parts.clone())];
    let pl1 = PlaylistBuilder {
        msn: broadcast_hls::MediaSequence::new(1),
        part_target_secs,
        closed: &closed,
        open_seq: Some(2),
        open_parts: &seg2_known_parts,
        preload_hint_next_index: Some(1),
        endlist: false,
    }
    .build();
    let pl1_text = pl1.to_m3u8().expect("valid playlist");

    // --- Wire an origin fixture serving byte content by URI (the fixture
    // knows about BOTH of segment 2's parts, even though playlist #1 only
    // numbers part 0 — part 1 is available to the preload-hint fetch). ---
    let mut parts_by_uri = std::collections::HashMap::new();
    for p in &seg1_parts {
        parts_by_uri.insert(abs_uri(&part_uri(p)), p.bytes.clone());
    }
    for p in &seg2_all_parts {
        parts_by_uri.insert(abs_uri(&part_uri(p)), p.bytes.clone());
    }
    let mut segments_by_uri = std::collections::HashMap::new();
    for s in &ready_segments {
        segments_by_uri.insert(abs_uri(&segment_uri(s)), s.bytes.clone());
    }
    let origin = Origin {
        init_bytes: init_bytes.clone(),
        parts_by_uri,
        segments_by_uri,
    };

    // === Drive the client ===
    let mut client = HlsClient::new(
        hls_runtime::client::HlsClientConfig::new(
            Url::parse(PLAYLIST_URL).expect("URL"),
            test_harness::collect::ts_limits(),
            crate::client_bounds::limits(),
            crate::client_bounds::bounds(),
            test_harness::isobmff_limits(),
        )
        .with_max_queued_output_bytes(core::num::NonZeroUsize::MAX),
    );

    // 1. First action: fetch the playlist (no LL info known yet).
    let first = client.poll().expect("first action");
    match &first {
        Action::FetchPlaylist(r) => {
            assert_eq!(r.url.as_str(), PLAYLIST_URL);
            assert!(r.blocking.is_none());
            assert!(!r.skip);
        }
        other => panic!("expected FetchPlaylist, got {other:?}"),
    }
    assert!(client.poll().is_none(), "nothing else queued yet");

    // 2. Feed playlist #1.
    client.on_playlist(pl1_text.as_bytes()).unwrap();
    let actions = drain_actions(&mut client);

    // Assert: init fetch requested.
    assert!(
        actions
            .iter()
            .any(|a| matches!(a, Action::FetchResource { id: ResourceId::Init, url, .. } if url.as_str() == INIT_URL)),
        "must request the init segment: {actions:#?}"
    );
    // Assert: every part of segment 1 requested.
    for p in &seg1_parts {
        let want_url = format!("http://origin/live/{}", part_uri(p));
        assert!(
            actions.iter().any(|a| matches!(a,
                Action::FetchResource { id: ResourceId::Part { msn, part }, url, .. }
                    if *msn == broadcast_hls::MediaSequence::new(1)
                        && *part == p.part_index
                        && url.as_str() == want_url
            )),
            "must request seg1 part {}: {actions:#?}",
            p.part_index
        );
    }
    // Assert: segment 2's known part (index 0) requested.
    assert!(
        actions.iter().any(|a| matches!(
            a,
            Action::FetchResource {
                id: ResourceId::Part { msn, part },
                ..
            } if *msn == broadcast_hls::MediaSequence::new(2)
                && *part == broadcast_hls::PartIndex::ZERO
        )),
        "must request seg2 part 0: {actions:#?}"
    );
    // Assert: the PRELOAD HINT (seg2 part index 1, not yet numbered as
    // EXT-X-PART) is prefetched too — this is the bar that a naive client
    // (which only requests numbered #EXT-X-PART lines) fails.
    assert!(
        actions.iter().any(|a| matches!(a,
            Action::FetchResource { id: ResourceId::Part { msn, part }, url, .. }
                if *msn == broadcast_hls::MediaSequence::new(2)
                    && *part == broadcast_hls::PartIndex::new(1)
                    && url.as_str() == "http://origin/live/seg2.1.m4s"
        )),
        "must prefetch the EXT-X-PRELOAD-HINT part (seg2 part 1): {actions:#?}"
    );
    // Assert: the next reload is a BLOCKING reload naming seg2/part 1 (the
    // next not-yet-available part, i.e. one past the known/prefetched part 0).
    let reload = actions
        .iter()
        .find(|a| matches!(a, Action::FetchPlaylist { .. }))
        .expect("a reload action must be queued");
    match reload {
        Action::FetchPlaylist(r) => {
            assert_eq!(r.url.as_str(), PLAYLIST_URL);
            let b = r.blocking.expect("must be a blocking reload (LL playlist)");
            assert_eq!(
                b.msn,
                broadcast_hls::MediaSequence::new(2),
                "blocking reload must target seg 2"
            );
            assert_eq!(
                b.part,
                Some(broadcast_hls::PartIndex::new(1)),
                "blocking reload must target the next unseen part"
            );
        }
        _ => unreachable!(),
    }
    let reload_url = reload.playlist_request_url().unwrap();
    assert!(reload_url.as_str().contains("_HLS_msn=2"), "{reload_url}");
    assert!(reload_url.as_str().contains("_HLS_part=1"), "{reload_url}");

    // 3. Deliver every FetchResource the client asked for, from the origin
    //    fixture (init, seg1's 3 parts, seg2's part 0, and the prefetched
    //    seg2 part 1 — delivered here even though it wasn't yet a numbered
    //    #EXT-X-PART, exactly as a real preload-hint fetch would complete
    //    before the next playlist reload confirms it).
    for a in &actions {
        if let Some((id, bytes)) = origin.fetch(a) {
            client.on_resource(id, &bytes).unwrap();
        }
    }

    // 4. Drain output: exactly one Init, then every sample fed to the
    //    segmenter, in order, byte-identical.
    let outputs = drain_outputs(&mut client);
    let mut got_init = false;
    let mut got_samples: Vec<Sample> = Vec::new();
    for o in outputs {
        match o {
            Output::Init(bytes) => {
                assert!(!got_init, "init must be emitted exactly once");
                assert_eq!(
                    bytes, init_bytes,
                    "init bytes must match the origin's init segment"
                );
                got_init = true;
            }
            Output::Samples { track_id, samples } => {
                assert!(got_init, "samples must follow init");
                assert_eq!(track_id, TrackId::new(1));
                got_samples.extend(samples);
            }
            Output::Tracks(_) | Output::DisplayChanged { .. } => {}
            other => panic!("unexpected output: {other:?}"),
        }
    }
    assert!(got_init);
    // Since r05-W27 a part never exceeds the part target: the sample that would
    // cross the target stays buffered for the next part, so the still-open
    // part's tail (strictly less than one part's worth of samples) is not yet
    // fetchable. Everything that IS fetchable must be an exact, gap-free prefix
    // of what was fed (the byte comparison below checks the prefix in order).
    const MAX_BUFFERED_TAIL_SAMPLES: usize = 11;
    assert!(
        got_samples.len() <= fed_samples.len()
            && fed_samples.len() - got_samples.len() < MAX_BUFFERED_TAIL_SAMPLES,
        "must reconstruct every fetchable sample (no gaps, no duplicates): got {} of {} fed",
        got_samples.len(),
        fed_samples.len()
    );
    for (got, want) in got_samples.iter().zip(fed_samples.iter()) {
        assert_eq!(got.data, want.data, "sample bytes must match exactly");
        assert_eq!(
            got.timing.and_then(|t| t.duration()),
            want.timing.and_then(|t| t.duration())
        );
        assert_eq!(got.flags.is_sync, want.flags.is_sync);
    }

    // === Dedup: playlist #2 shows segment 2 closed with the SAME parts
    // (0 and 1, both already delivered) — must produce ZERO new fetch
    // actions for segment 2 (no re-fetch of the whole segment, no re-fetch
    // of its already-delivered parts), only the next reload. ===
    let seg2_closed = SegmentInfo::new(
        Vec::new(), // never fetched whole in the LL (parts-coalesce) path
        seg2_all_parts.iter().map(|p| p.duration).sum(),
        2,
    )
    .with_part_count(2);
    let closed2 = vec![
        (ready_segments[0].clone(), seg1_parts.clone()),
        (seg2_closed, seg2_all_parts.clone()),
    ];
    let pl2 = PlaylistBuilder {
        msn: broadcast_hls::MediaSequence::new(1),
        part_target_secs,
        closed: &closed2,
        open_seq: None,
        open_parts: &[],
        preload_hint_next_index: None,
        endlist: true, // end the stream so we can assert EndOfStream too.
    }
    .build();
    client
        .on_playlist(pl2.to_m3u8().expect("valid playlist").as_bytes())
        .unwrap();
    let actions2 = drain_actions(&mut client);
    assert!(
        actions2.is_empty(),
        "closing an already-fully-delivered segment must not trigger new fetches: {actions2:#?}"
    );
    let outputs2 = drain_outputs(&mut client);
    assert_eq!(
        outputs2.len(),
        1,
        "no new samples (dedup) — just EndOfStream: {outputs2:#?}"
    );
    assert!(matches!(outputs2[0], Output::EndOfStream));

    let _ = seg;
    let _ = ready_parts.drain(..); // silence unused-mut if the compiler flags it
}

// ===========================================================================
// Issue #717 slice 1 fix: `CAN-BLOCK-RELOAD=NO` must not be blocked on.
// ===========================================================================

/// An origin that carries LL-HLS tags (`PART-INF`/`PART`) but explicitly
/// declines blocking reload (`CAN-BLOCK-RELOAD=NO`) must get a plain,
/// non-blocking reload + a `Wait` backoff hint — not a blocking
/// `_HLS_msn`/`_HLS_part` request. A client that infers blocking support
/// from `low_latency.is_some()` alone (the pre-fix behaviour) fails this.
#[test]
fn can_block_reload_no_yields_non_blocking_reload_with_backoff() {
    let pl = MediaPlaylist {
        version: 9,
        target_duration: 2,
        msn: broadcast_hls::MediaSequence::new(0),
        discontinuity_sequence: 0,
        segments: vec![MediaSegment {
            uri: "seg0.m4s".to_string(),
            duration: DecimalSeconds::new(1.0).unwrap(),
            discontinuous: false,
            parts: vec![
                PartSpec::new("seg0.0.m4s".to_string(), DecimalSeconds::new(1.0).unwrap())
                    .with_independent(true),
            ],
            byte_range: None,
            map: Some(
                MapTag {
                    uri: INIT_URL.to_string(),
                    byte_range: None,
                    extra_attrs: vec![],
                }
                .into(),
            ),
            ..Default::default()
        }],
        open_segment: None,
        endlist: false,
        extra_tags: vec![],
        low_latency: Some(
            LowLatencyConfig::default()
                .with_part_target(DecimalSeconds::new(0.5).unwrap())
                .with_part_hold_back(DecimalSeconds::new(1.5).unwrap())
                .with_can_block_reload(false),
        ),
        iframes_only: false,
        rendition_reports: vec![],
        skip: None,
        ..Default::default()
    };

    let mut client = HlsClient::new(
        hls_runtime::client::HlsClientConfig::new(
            Url::parse(PLAYLIST_URL).expect("URL"),
            test_harness::collect::ts_limits(),
            crate::client_bounds::limits(),
            crate::client_bounds::bounds(),
            test_harness::isobmff_limits(),
        )
        .with_max_queued_output_bytes(core::num::NonZeroUsize::MAX),
    );
    let _ = client.poll(); // discard the initial plain GET
    client
        .on_playlist(pl.to_m3u8().expect("valid playlist").as_bytes())
        .unwrap();
    let actions = drain_actions(&mut client);

    let reload = actions
        .iter()
        .find(|a| matches!(a, Action::FetchPlaylist { .. }))
        .expect("a reload action must be queued");
    match reload {
        Action::FetchPlaylist(r) => {
            assert!(
                r.blocking.is_none(),
                "CAN-BLOCK-RELOAD=NO must never produce a blocking reload: {reload:?}"
            );
        }
        _ => unreachable!(),
    }
    assert!(
        actions.iter().any(|a| matches!(a, Action::Wait(_))),
        "a non-blocking reload must be paced with a Wait backoff hint: {actions:#?}"
    );
}

// ===========================================================================
// Non-LL (full-segment) fallback.
// ===========================================================================

#[test]
fn non_ll_playlist_plays_via_full_segment_fallback() {
    let mut seg = LlHlsSegmenter::with_part_target(
        vec![video_track()],
        timescale(1000),
        Duration::from_secs(1),
        Duration::from_millis(100_000),
        test_harness::pending_limits(),
    )
    .unwrap();
    let mut fed_samples: Vec<Sample> = Vec::new();
    for i in 0..30u8 {
        let s = vsample(i == 0, i);
        fed_samples.push(s.clone());
        seg.push(TrackId::new(1), s).unwrap();
    }
    // NOTE: this trailing keyframe closes segment 1 (30 samples) and, since
    // it is itself pushed as the first sample of segment 2, `flush()` then
    // closes that (tiny, 1-sample) segment 2 too — so `take_ready_segments()`
    // below returns *two* segments. Only segment 1 (the 30 fed_samples) is
    // exercised by this playlist/test; segment 2 is deliberately ignored.
    seg.push(TrackId::new(1), vsample(true, 200)).unwrap();
    seg.flush().unwrap();
    let init_bytes = seg.init_segment().unwrap();
    let segments = seg.take_ready_segments();
    let seg1_info = segments
        .into_iter()
        .find(|s| s.segment_seq == 1)
        .expect("segment 1 must have closed");
    let _ = seg.take_ready_parts(); // part target absurdly large: expect exactly the tail part; ignored here, whole-segment path only.

    // A plain (non-LL) playlist: no `low_latency`, segments carry no parts.
    let pl = MediaPlaylist {
        version: 3,
        target_duration: 2,
        msn: broadcast_hls::MediaSequence::new(0),
        discontinuity_sequence: 0,
        segments: vec![MediaSegment {
            uri: "seg1.m4s".to_string(),
            // Test fixture data: see `part_spec` above.
            duration: DecimalSeconds::from_duration(seg1_info.duration),
            discontinuous: false,
            parts: vec![],
            byte_range: None,
            map: Some(
                MapTag {
                    uri: INIT_URL.to_string(),
                    byte_range: None,
                    extra_attrs: vec![],
                }
                .into(),
            ),
            ..Default::default()
        }],
        open_segment: None,
        endlist: true,
        extra_tags: vec![],
        low_latency: None,
        iframes_only: false,
        rendition_reports: vec![],
        skip: None,
        ..Default::default()
    };

    let mut client = HlsClient::new(
        hls_runtime::client::HlsClientConfig::new(
            Url::parse(PLAYLIST_URL).expect("URL"),
            test_harness::collect::ts_limits(),
            crate::client_bounds::limits(),
            crate::client_bounds::bounds(),
            test_harness::isobmff_limits(),
        )
        .with_max_queued_output_bytes(core::num::NonZeroUsize::MAX),
    );
    let _ = client.poll();
    client
        .on_playlist(pl.to_m3u8().expect("valid playlist").as_bytes())
        .unwrap();
    let actions = drain_actions(&mut client);

    // Non-LL playlist must not request a blocking reload.
    assert!(
        !actions.iter().any(|a| matches!(
            a,
            Action::FetchPlaylist(r) if r.blocking.is_some()
        )),
        "non-LL playlist must never request a blocking reload: {actions:#?}"
    );
    // Must request the init + the whole segment (no parts to request).
    assert!(actions.iter().any(|a| matches!(
        a,
        Action::FetchResource {
            id: ResourceId::Init,
            ..
        }
    )));
    assert!(actions.iter().any(|a| matches!(
        a,
        Action::FetchResource { id: ResourceId::Segment { msn }, url, .. }
            if *msn == broadcast_hls::MediaSequence::ZERO
                && url.as_str() == "http://origin/live/seg1.m4s"
    )));

    for a in &actions {
        match a {
            Action::FetchResource {
                id: ResourceId::Init,
                ..
            } => {
                client.on_resource(ResourceId::Init, &init_bytes).unwrap();
            }
            Action::FetchResource {
                id: id @ ResourceId::Segment { msn },
                ..
            } if *msn == broadcast_hls::MediaSequence::ZERO => {
                client.on_resource(*id, &seg1_info.bytes).unwrap();
            }
            _ => {}
        }
    }

    let outputs = drain_outputs(&mut client);
    let mut got_samples: Vec<Sample> = Vec::new();
    let mut saw_init = false;
    let mut saw_end = false;
    for o in outputs {
        match o {
            Output::Init(bytes) => {
                assert_eq!(bytes, init_bytes);
                saw_init = true;
            }
            Output::Samples { samples, .. } => got_samples.extend(samples),
            Output::EndOfStream => saw_end = true,
            Output::Tracks(_) | Output::DisplayChanged { .. } => {}
            other => panic!("unexpected output: {other:?}"),
        }
    }
    assert!(saw_init, "must emit init even on the fallback path");
    assert!(saw_end, "endlist playlist must emit EndOfStream");
    assert_eq!(got_samples.len(), fed_samples.len());
    for (got, want) in got_samples.iter().zip(fed_samples.iter()) {
        assert_eq!(got.data, want.data);
    }
}
