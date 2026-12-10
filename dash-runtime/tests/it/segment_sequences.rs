//! Segment Sequences (ISO/IEC 23009-1 5.3.9.7): every Partial Segment in
//! order, with its own URL and time, from the two livesim2 snapshots.
//!
//! `VERIFICATION.md` section 4 records two contradictions in the published
//! edition: Table 19 forbids `@k` on a SegmentTemplate while 5.3.9.7.1
//! requires it (follow 5.3.9.7.1), and 5.3.9.7.1 case 3 names `Pattern.P@p`
//! absent from the schema (use `P@ssp`).

use crate::common;
use broadcast_core::ParseWith;
use broadcast_core::stage::Stage;
use broadcast_dash::Mpd;
use dash_runtime::address::{PlanOptions, plan_representation};
use dash_runtime::selection::RepRef;
use dash_runtime::timing::live_edge::newest_complete;
use jiff::Timestamp;

const BOUNDS: dash_runtime::limits::AddressBounds =
    dash_runtime::limits::AddressBounds::for_profile(broadcast_core::Profile::Headend)
        .with_max_timeline_segments(1_000_000)
        .with_max_base_candidates(64);

fn loaded(rel: &str) -> common::Loaded {
    common::load_any(rel).unwrap_or_else(|| panic!("missing fixture {rel}"))
}

fn mpd(rel: &str) -> Mpd {
    let bytes = std::fs::read(test_fixtures::require(rel, "dash segment sequences").unwrap())
        .unwrap_or_else(|e| panic!("{rel}: {e}"));
    Mpd::parse_with(&bytes, &test_harness::limits::dash()).unwrap_or_else(|e| panic!("{rel}: {e}"))
}

#[test]
fn k_subnumber_number_plans_every_committed_partial_segment() {
    // livesim2 snapshot: AST 1970-01-01, startNumber=0, k=4, and @duration
    // 96000 at 48 kHz (A48) / 180000 at 90 kHz (V300), both 2 s Sequences.
    // 5.3.9.5.3: Sequence Number N starts at (N - startNumber) * d ticks;
    // 5.3.9.7.1 case 1: Partial s starts floor(s * d / 4) after it, and the
    // default plan (no caller numbering) puts Partial s of Number N at index
    // (N - 0) * 4 + s. The committed Sequences are 898 453 402 and 898 453 403
    // (898 453 402 * 2 s = 1 796 906 804 s after AST).
    let m = mpd("dash/segment-sequences/k-subnumber-number/Manifest.mpd");
    assert_eq!(m.publish_time.unwrap(), Timestamp::UNIX_EPOCH);
    let horizon = Timestamp::from_second(1_796_906_820).unwrap();
    for (set, id, d) in [(0, "A48", 96_000u64), (1, "V300", 180_000u64)] {
        let planned = plan_representation(
            &m,
            RepRef::at(0, set, 0),
            &PlanOptions::new(BOUNDS).with_horizon(horizon),
        )
        .unwrap_or_else(|e| panic!("{id}: {e}"));
        let plan = &planned.plan;
        assert_eq!(plan.len(), None, "{id}: live template with no Period end");
        let fixture = loaded("dash/segment-sequences/k-subnumber-number/Manifest.mpd");
        let first = 898_453_402u64 * 4;
        for number in [898_453_402u64, 898_453_403] {
            for sub in 0..4u64 {
                let index = number * 4 + sub;
                let segment = plan.get(index).unwrap().unwrap();
                // Partial duration d / 4 (A48 24 000 ticks, V300 45 000).
                let start = number * d + sub * d / 4;
                assert_eq!(segment.reference, format!("{id}/{number}_{sub}.m4s"));
                assert_eq!(segment.number, number, "{id} {index}");
                assert_eq!(segment.sub_number, sub, "{id} {index}");
                assert_eq!(segment.sequence_time_ticks, number * d, "{id} {index}");
                assert_eq!(segment.time_ticks, start, "{id} {index}");
                assert_eq!(segment.duration_ticks, d / 4, "{id} {index}");
                assert_eq!(segment.partials_per_sequence, 4, "{id} {index}");
                assert!(segment.is_partial, "{id} {index}");
                // 5.3.9.7.1 NOTE 2: each Partial is available at its own end,
                // AST + (N * 2 s) + (s + 1) * 0.5 s.
                let end_ms = i64::try_from(number * 2_000 + (sub + 1) * 500).unwrap();
                assert_eq!(
                    segment.available_from,
                    Some(Timestamp::from_millisecond(end_ms).unwrap()),
                    "{id} {index}"
                );
                let path = fixture.file_of(&planned, &segment.reference);
                assert!(path.is_file(), "{}", path.display());
            }
        }
        let tracks = demuxed_samples(
            "dash/segment-sequences/k-subnumber-number/Manifest.mpd",
            &planned,
            first..first + 8,
        );
        assert_plays_in_order(&tracks);
    }
}

#[test]
fn k_subnumber_timeline_plans_every_partial_of_every_sequence() {
    // A48: S t=86251525630976, then runs of (d=96256, r=2) and (d=95232)
    // alternating, 8 runs of three Sequences and 7 of one: 31 Sequences.
    // V300: S t=161721610560000 d=180000 r=30: 31 Sequences. Every S has
    // k=4; d/4 is exact for all three durations (24064, 23808, 45000).
    // 5.3.9.7.2: $Time$ is the Sequence start for all its Partials; Table 24:
    // a Sequence starts where the previous one ended.
    let m = mpd("dash/segment-sequences/k-subnumber-timeline/Manifest.mpd");
    let publish = m.publish_time.unwrap();
    let mut audio_runs = Vec::new();
    for _ in 0..7 {
        audio_runs.push((96_256u64, 3u64));
        audio_runs.push((95_232, 1));
    }
    audio_runs.push((96_256, 3));
    let fixture = loaded("dash/segment-sequences/k-subnumber-timeline/Manifest.mpd");
    for (set, id, t0, runs) in [
        (0, "A48", 86_251_525_630_976u64, audio_runs),
        (1, "V300", 161_721_610_560_000, vec![(180_000, 31)]),
    ] {
        let planned = plan_representation(&m, RepRef::at(0, set, 0), &PlanOptions::new(BOUNDS))
            .unwrap_or_else(|e| panic!("{id}: {e}"));
        let plan = &planned.plan;
        let mut want = Vec::new();
        let mut t = t0;
        for (d, n) in runs {
            for _ in 0..n {
                for sub in 0..4u64 {
                    want.push((
                        format!("{id}/{t}_{sub}.m4s"),
                        t,
                        t + sub * d / 4,
                        d / 4,
                        sub,
                    ));
                }
                t += d;
            }
        }
        assert_eq!(want.len(), 31 * 4, "{id}");
        assert_eq!(plan.len(), Some(124), "{id}");
        let got: Vec<_> = plan
            .iter()
            .map(|s| {
                assert_eq!(s.partials_per_sequence, 4);
                (
                    s.reference,
                    s.sequence_time_ticks,
                    s.time_ticks,
                    s.duration_ticks,
                    s.sub_number,
                )
            })
            .collect();
        assert_eq!(got, want, "{id}");
        for (reference, ..) in want.iter().take(8) {
            let path = fixture.file_of(&planned, reference);
            assert!(path.is_file(), "{id} {reference}: {}", path.display());
        }
        assert!(newest_complete(plan, publish).is_some(), "{id}");
        let tracks = demuxed_samples(
            "dash/segment-sequences/k-subnumber-timeline/Manifest.mpd",
            &planned,
            0..8,
        );
        assert_plays_in_order(&tracks);
    }
}

fn demuxed_samples(
    rel: &str,
    planned: &dash_runtime::address::PlannedRepresentation,
    indices: std::ops::Range<u64>,
) -> Vec<test_harness::collect::CollectedTrack> {
    let loaded = loaded(rel);
    let mut demux = transmux::mp4_demux::Mp4Demux::sequential(
        transmux::mp4_demux::Mp4DemuxConfig::new(test_harness::isobmff_limits()),
    );
    let mut events = Vec::new();
    let init = loaded.file_of(planned, &planned.plan.init().unwrap().reference);
    feed(&mut demux, &init, &mut events);
    for at in indices {
        let seg = planned.plan.get(at).unwrap().unwrap();
        let path = loaded.file_of(planned, &seg.reference);
        feed(&mut demux, &path, &mut events);
    }
    demux.finish().unwrap();
    while let Some(e) = demux.poll() {
        events.push(e);
    }
    test_harness::collect::media_from_events(events).tracks
}

fn feed(
    demux: &mut transmux::mp4_demux::Mp4Demux,
    path: &std::path::Path,
    events: &mut Vec<transmux::DemuxEvent>,
) {
    let bytes = std::fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    demux
        .feed(
            transmux::mp4_demux::Mp4Input::Next(&bytes),
            broadcast_core::stage::Instant::ZERO,
        )
        .unwrap();
    demux
        .feed(
            transmux::mp4_demux::Mp4Input::SegmentEnd,
            broadcast_core::stage::Instant::ZERO,
        )
        .unwrap();
    while let Some(e) = demux.poll() {
        events.push(e);
    }
}

fn assert_plays_in_order(tracks: &[test_harness::collect::CollectedTrack]) {
    assert!(!tracks.is_empty());
    for track in tracks {
        assert!(!track.samples.is_empty(), "{}", track.spec.track_id);
        let mut end = None;
        for (at, sample) in track.samples.iter().enumerate() {
            let dts = sample.timing.and_then(|t| t.dts()).unwrap();
            if let Some(previous_end) = end {
                assert_eq!(
                    previous_end, dts,
                    "{} sample {at}: gap or overlap",
                    track.spec.track_id
                );
            }
            end = Some(dts + i64::from(sample.timing.and_then(|t| t.duration()).unwrap()));
        }
    }
}

const SPEC_MPD: &str = r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static"
 mediaPresentationDuration="PT4S">
 <Period><AdaptationSet mimeType="video/mp4">
  <SegmentTemplate timescale="1000" duration="2000" k="4" startNumber="1"
   media="$RepresentationID$/$Number$_$SubNumber$.m4s"/>
  <Representation id="v" bandwidth="1"/>
 </AdaptationSet></Period></MPD>"#;

#[test]
fn end_sub_number_caps_the_last_sequence() {
    let xml = SPEC_MPD.replace(r#"k="4""#, r#"k="4" endSubNumber="1""#);
    let m = Mpd::parse_with(xml.as_bytes(), &test_harness::limits::dash()).unwrap();
    let plan = plan_representation(&m, RepRef::at(0, 0, 0), &PlanOptions::new(BOUNDS))
        .unwrap()
        .plan;
    assert_eq!(plan.len(), Some(6));
    let refs: Vec<_> = plan.iter().map(|s| s.reference).collect();
    assert_eq!(refs.last().unwrap(), "v/2_1.m4s");
}

#[test]
fn ssp_pattern_plans_the_partial_segments_of_each_sequence() {
    let xml = r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static"
 mediaPresentationDuration="PT4S">
 <Period><AdaptationSet mimeType="video/mp4">
  <SegmentTemplate timescale="1000" media="$RepresentationID$/$Time$_$SubNumber$.m4s"
   initialization="$RepresentationID$/init.mp4">
   <SegmentTimeline>
    <Pattern id="1"><P d="1600" k="4"/></Pattern>
    <S t="0" ssp="1" r="1"/>
   </SegmentTimeline>
  </SegmentTemplate>
  <Representation id="v" bandwidth="1"/>
 </AdaptationSet></Period></MPD>"#;
    let m = Mpd::parse_with(xml.as_bytes(), &test_harness::limits::dash()).unwrap();
    let plan = plan_representation(&m, RepRef::at(0, 0, 0), &PlanOptions::new(BOUNDS))
        .unwrap()
        .plan;
    assert_eq!(plan.len(), Some(8));
    let refs: Vec<_> = plan.iter().map(|s| s.reference).collect();
    assert_eq!(refs[0], "v/0_0.m4s");
    assert_eq!(refs[3], "v/0_3.m4s");
    assert_eq!(refs[4], "v/1600_0.m4s");
    assert_eq!(refs[7], "v/1600_3.m4s");
    for segment in plan.iter() {
        assert_eq!(segment.duration_ticks, 400);
    }
}

#[test]
fn p_ssp_pattern_of_patterns_plan_partial_segments() {
    let xml = r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static"
 mediaPresentationDuration="PT4S">
 <Period><AdaptationSet mimeType="video/mp4">
  <SegmentTemplate timescale="1000" media="$RepresentationID$/$Number$_$SubNumber$.m4s">
   <SegmentTimeline>
    <Pattern id="1"><P d="800" k="2"/></Pattern>
    <Pattern id="2"><P ssp="1" r="1"/></Pattern>
    <S ssp="2" r="1"/>
   </SegmentTimeline>
  </SegmentTemplate>
  <Representation id="v" bandwidth="1"/>
 </AdaptationSet></Period></MPD>"#;
    let m = Mpd::parse_with(xml.as_bytes(), &test_harness::limits::dash()).unwrap();
    let plan = plan_representation(&m, RepRef::at(0, 0, 0), &PlanOptions::new(BOUNDS))
        .unwrap()
        .plan;
    assert_eq!(plan.len(), Some(4));
    let subs: Vec<_> = plan.iter().map(|s| s.sub_number).collect();
    assert_eq!(subs, vec![0, 1, 0, 1]);
}

#[test]
fn the_live_client_joins_the_number_snapshot_at_the_live_edge() {
    // Wall clock 1 796 906 810.2 s. Presentation delay (DASH-IF IOP 4.3.3.2.2,
    // no @suggestedPresentationDelay): max(4 s, 3 * 2.006 s) = 6.018 s, so
    // T_join = 1 796 906 804.182 s, inside Partial 0 of Number 898 453 402
    // (804.0 to 804.5 s). The newest complete Partial (end at or before
    // 810.2 s) is Number 898 453 404 sub 3, so the join is not clamped. The
    // client must ask for 898453402_0 .. 898453403_3 in order on both
    // Representations, with the committed bytes, and play samples.
    let rel = "dash/segment-sequences/k-subnumber-number/Manifest.mpd";
    let fixture = loaded(rel);
    let mpd_bytes = std::fs::read(test_fixtures::require(rel, "dash segment sequences").unwrap())
        .expect("MPD bytes");
    let root = fixture.url.to_file_path().unwrap();
    let root = root.parent().unwrap().to_owned();
    let doc = url::Url::parse("http://dash.test/segment-sequences/k-subnumber-number/Manifest.mpd")
        .unwrap();
    let mut client =
        dash_runtime::client::DashClient::new(dash_runtime::client::DashClientConfig::new(
            doc,
            test_harness::dash::dash_config(),
            test_harness::dash::pull_limits(),
        ));
    let start = broadcast_core::stage::Instant::from_micros(5_000_000);
    client.set_wall_clock(
        Timestamp::from_millisecond(1_796_906_810_200).unwrap(),
        start,
    );
    let mut requested: std::collections::BTreeMap<String, Vec<String>> = Default::default();
    let mut sampled = std::collections::BTreeSet::new();
    let mut tracks = 0;
    let mut beyond = false;
    for round in 0..16u64 {
        let now = broadcast_core::stage::Instant::from_micros(5_000_000 + round * 250_000);
        while let Some(action) = client.poll(now) {
            match action {
                dash_runtime::client::Action::FetchMpd { .. } => client
                    .on_mpd_with(
                        &mpd_bytes,
                        &dash_runtime::client::ResponseMeta::at(now),
                        now,
                    )
                    .unwrap(),
                dash_runtime::client::Action::FetchUtcTiming { id, .. } => client
                    .on_utc_failure(id, broadcast_net::failures::Failure::Status(404), now)
                    .unwrap(),
                dash_runtime::client::Action::FetchInit { id, url, .. }
                | dash_runtime::client::Action::FetchSegment { id, url, .. } => {
                    let tail = url
                        .path()
                        .strip_prefix("/segment-sequences/k-subnumber-number/")
                        .unwrap_or_else(|| panic!("unexpected request {url}"))
                        .to_owned();
                    let (rep, name) = tail.split_once('/').unwrap();
                    if matches!(id, dash_runtime::client::ResourceId::Segment { .. }) {
                        let list = requested.entry(rep.to_owned()).or_default();
                        if list.len() == 8 {
                            beyond = true;
                            break;
                        }
                        list.push(name.to_owned());
                    }
                    let bytes =
                        std::fs::read(root.join(&tail)).unwrap_or_else(|e| panic!("{url}: {e}"));
                    match id {
                        dash_runtime::client::ResourceId::Init { .. } => {
                            client.on_init(id, &bytes, now).unwrap();
                        }
                        dash_runtime::client::ResourceId::Segment { .. } => {
                            client.on_segment(id, &bytes, now).unwrap();
                        }
                        other => panic!("no {other:?} in this MPD"),
                    }
                }
                other => panic!("unexpected action {other:?}"),
            }
        }
        while let Some(output) = client.next_output() {
            match output {
                dash_runtime::client::Output::Samples { track_id, samples } => {
                    assert!(!samples.is_empty());
                    sampled.insert(track_id);
                }
                dash_runtime::client::Output::Tracks(t) => tracks = t.len(),
                dash_runtime::client::Output::Fatal(kind) => panic!("fatal {kind:?}"),
                _ => {}
            }
        }
        if beyond {
            break;
        }
    }
    let want: Vec<String> = (898_453_402u64..898_453_404)
        .flat_map(|n| (0..4).map(move |s| format!("{n}_{s}.m4s")))
        .collect();
    assert_eq!(requested.get("A48"), Some(&want), "{requested:?}");
    assert_eq!(requested.get("V300"), Some(&want), "{requested:?}");
    assert_eq!(tracks, 2);
    assert_eq!(sampled.len(), 2, "samples from both tracks");
}
