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
fn k_subnumber_number_plans_every_partial_segment_in_order() {
    let m = mpd("dash/segment-sequences/k-subnumber-number/Manifest.mpd");
    let publish = m.publish_time.unwrap();
    assert_eq!(publish, Timestamp::UNIX_EPOCH);
    let horizon = Timestamp::from_second(1_796_906_804).unwrap();
    for (set, id) in [(0, "A48"), (1, "V300")] {
        let planned = plan_representation(
            &m,
            RepRef::at(0, set, 0),
            &PlanOptions::new(BOUNDS).with_horizon(horizon),
        )
        .unwrap_or_else(|e| panic!("{id}: {e}"));
        let plan = &planned.plan;
        assert_eq!(plan.len(), None, "{id}: live template with no Period end");
        let mut names = Vec::new();
        for at in 0..8usize {
            let segment = plan.get(at as u64).unwrap().unwrap();
            assert_eq!(segment.sub_number, (at % 4) as u64, "{id} at {at}");
            assert_eq!(segment.partials_per_sequence, 4, "{id} at {at}");
            assert!(segment.is_partial, "{id} at {at}");
            let name = format!("{id}/{}_{}.m4s", segment.number, segment.sub_number);
            assert_eq!(segment.reference, name, "{id} at {at}");
            let path = loaded("dash/segment-sequences/k-subnumber-number/Manifest.mpd")
                .file_of(&planned, &segment.reference);
            assert!(path.is_file(), "{}", path.display());
            names.push(name);
            if at > 0 && at % 4 != 0 {
                let prev = plan.get(at as u64 - 1).unwrap().unwrap();
                if at % 4 != 0 {
                    assert_eq!(
                        prev.sequence_time_ticks, segment.sequence_time_ticks,
                        "{id} gap at {at}"
                    );
                }
                assert_eq!(
                    segment.time_ticks,
                    segment.sequence_time_ticks + segment.duration_ticks * (at % 4) as u64
                );
            }
        }
        assert_eq!(
            names,
            (898_453_402..898_453_404)
                .flat_map(|n| (0..4).map(move |s| format!("{id}/{n}_{s}.m4s")))
                .collect::<Vec<_>>()
        );
        assert_eq!(
            plan.get(0).unwrap().unwrap().available_from,
            Some(horizon + std::time::Duration::from_millis(500)),
            "{id}: partial completes at its own availability time (5.3.9.7.1 note 2)"
        );
        let tracks = demuxed_samples(
            "dash/segment-sequences/k-subnumber-number/Manifest.mpd",
            &planned,
            8,
        );
        assert_plays_in_order(&tracks);
    }
}

#[test]
fn k_subnumber_timeline_plans_every_partial_segment_in_order() {
    let m = mpd("dash/segment-sequences/k-subnumber-timeline/Manifest.mpd");
    let publish = m.publish_time.unwrap();
    let audio_rep = 0;
    let video_rep = 1;
    for (set, id) in [(audio_rep, "A48"), (video_rep, "V300")] {
        let planned = plan_representation(&m, RepRef::at(0, set, 0), &PlanOptions::new(BOUNDS))
            .unwrap_or_else(|e| panic!("{id}: {e}"));
        let plan = &planned.plan;
        let mut names = Vec::new();
        for at in 0..8usize {
            let segment = plan.get(at as u64).unwrap().unwrap();
            assert_eq!(segment.sub_number, (at % 4) as u64, "{id} at {at}");
            assert_eq!(segment.partials_per_sequence, 4, "{id} at {at}");
            if at > 0 {
                let prev = plan.get(at as u64 - 1).unwrap().unwrap();
                if at % 4 != 0 {
                    assert_eq!(
                        prev.sequence_time_ticks, segment.sequence_time_ticks,
                        "{id} gap at {at}"
                    );
                }
                assert_eq!(
                    segment.time_ticks,
                    segment.sequence_time_ticks + segment.duration_ticks * (at % 4) as u64
                );
                if at % 4 != 0 {
                    assert_eq!(
                        prev.sequence_time_ticks, segment.sequence_time_ticks,
                        "{id} time at {at}"
                    );
                } else {
                    assert!(segment.sequence_time_ticks > prev.sequence_time_ticks);
                }
            }
            let path = loaded("dash/segment-sequences/k-subnumber-timeline/Manifest.mpd")
                .file_of(&planned, &segment.reference);
            assert!(
                path.is_file(),
                "{id} {}: {}",
                segment.reference,
                path.display()
            );
            names.push(segment.reference);
        }
        assert_eq!(plan.len().unwrap() % 4, 0, "{id}: whole sequences");
        assert_eq!(names.len(), 8, "{id}: two committed sequences");
        assert!(newest_complete(plan, publish).is_some(), "{id}");
        let tracks = demuxed_samples(
            "dash/segment-sequences/k-subnumber-timeline/Manifest.mpd",
            &planned,
            8,
        );
        assert_plays_in_order(&tracks);
    }
}

fn demuxed_samples(
    rel: &str,
    planned: &dash_runtime::address::PlannedRepresentation,
    n: u64,
) -> Vec<test_harness::collect::CollectedTrack> {
    let loaded = loaded(rel);
    let mut demux = transmux::mp4_demux::Mp4Demux::sequential(
        transmux::mp4_demux::Mp4DemuxConfig::new(test_harness::isobmff_limits()),
    );
    let mut events = Vec::new();
    let init = loaded.file_of(planned, &planned.plan.init().unwrap().reference);
    feed(&mut demux, &init, &mut events);
    for at in 0..n {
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
    <S ssp="2"/>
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
fn the_live_client_requests_the_committed_partial_segment_names() {
    let rel = "dash/segment-sequences/k-subnumber-number/Manifest.mpd";
    let loaded = loaded(rel);
    let mpd_bytes = std::fs::read(test_fixtures::require(rel, "dash segment sequences").unwrap())
        .expect("MPD bytes");
    let doc = url::Url::parse("http://dash.test/segment-sequences/k-subnumber-number/Manifest.mpd")
        .unwrap();
    let mut client =
        dash_runtime::client::DashClient::new(dash_runtime::client::DashClientConfig::new(
            doc,
            test_harness::dash::dash_config(),
            test_harness::dash::pull_limits(),
        ));
    // The snapshot's availability window is at the wall clock of the capture,
    // not at its placeholder `publishTime` of 1970.
    let play_now = broadcast_core::stage::Instant::from_micros(5_000_000);
    client.set_wall_clock(Timestamp::from_second(1_796_906_802).unwrap(), play_now);
    let mut requested = Vec::new();
    for round in 0..8 {
        let now = broadcast_core::stage::Instant::from_micros(5_000_000 + round * 1_000_000);
        while let Some(action) = client.poll(now) {
            match action {
                dash_runtime::client::Action::FetchMpd { .. } => {
                    client
                        .on_mpd_with(
                            &mpd_bytes,
                            &dash_runtime::client::ResponseMeta::at(now),
                            now,
                        )
                        .unwrap();
                }
                dash_runtime::client::Action::FetchUtcTiming { id, .. } => {
                    client
                        .on_utc_failure(id, broadcast_net::failures::Failure::Status(404), now)
                        .unwrap();
                }
                dash_runtime::client::Action::FetchInit { id, url, .. }
                | dash_runtime::client::Action::FetchSegment { id, url, .. } => {
                    let name = url.path().rsplit('/').next().unwrap().to_owned();
                    if matches!(id, dash_runtime::client::ResourceId::Segment { .. }) {
                        requested.push(name.clone());
                    }
                    let root = loaded.url.to_file_path().unwrap();
                    let root = root.parent().unwrap().to_owned();
                    let tail = url
                        .path()
                        .rsplit_once("/segment-sequences/k-subnumber-number/")
                        .unwrap()
                        .1;
                    let bytes =
                        std::fs::read(root.join(tail)).unwrap_or_else(|e| panic!("{url}: {e}"));
                    let outcome = match id {
                        dash_runtime::client::ResourceId::Init { .. } => {
                            client.on_init(id, &bytes, now)
                        }
                        dash_runtime::client::ResourceId::Segment { .. } => {
                            client.on_segment(id, &bytes, now)
                        }
                        _ => Ok(()),
                    };
                    outcome.unwrap();
                }
                dash_runtime::client::Action::FetchIndex { .. } => {}
                _ => {}
            }
        }
        while let Some(output) = client.next_output() {
            if matches!(output, dash_runtime::client::Output::Samples { .. }) {
                requested.sort();
                requested.dedup();
                assert!(
                    requested.iter().all(|n| n.ends_with("_0.m4s")
                        || n.ends_with("_1.m4s")
                        || n.ends_with("_2.m4s")
                        || n.ends_with("_3.m4s")),
                    "{requested:?}"
                );
                assert!(
                    requested.iter().any(|n| n.contains("898453402")),
                    "{requested:?}"
                );
                return;
            }
        }
    }
    panic!("no samples from the live SSR; requested {requested:?}");
}
