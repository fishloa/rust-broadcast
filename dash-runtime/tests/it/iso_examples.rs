//! The ISO/IEC 23009-1:2026 (6th edition) example MPDs as an independent parse corpus.
//!
//! `private/specs/iso_iec_23009-1_dash_2026_ed6_schema/` ships 41 example MPDs written by the
//! standard's editors (electronic inserts of the standard, kept private). Every one validates
//! against the same directory's `DASH-MPD.xsd`, so they are an oracle that is NOT our own
//! writer round-tripping itself. For each example this test asserts that
//! [`Mpd::parse`] accepts it and that the number of `Period`,
//! `AdaptationSet` and `Representation` elements it extracts equals an independent count of
//! those start tags (quick-xml, no shared code with the parser).
//!
//!
//! `example_G27.mpd` carries a `SegmentTimeline` `Pattern` with `S@p`/`S@pE`; it is planned
//! and its durations are checked against the pattern read from the same file
//! (ISO/IEC 23009-1:2026 5.3.9.6.5, `private/specs-verified/dash/23009-1-2026/05-3-9-6-segment-timeline.md`).
use broadcast_core::ParseWith;
use broadcast_dash::Mpd;
use dash_runtime::address::{PlanOptions, plan_representation};
use dash_runtime::selection::RepRef;
use quick_xml::Reader;
use quick_xml::events::Event;

fn schema_dir() -> Option<std::path::PathBuf> {
    // `private_root()` honours SKIP_PRIVATE_FIXTURES=1 and the checkout rules of
    // test_fixtures (it also resolves a linked worktree's main checkout).
    let Some(root) = test_fixtures::private_root() else {
        eprintln!("SKIPPED dash_iso_examples: private repo not available");
        return None;
    };
    let dir = root.join("specs/iso_iec_23009-1_dash_2026_ed6_schema");
    if dir.join("DASH-MPD.xsd").is_file() {
        Some(dir)
    } else {
        panic!(
            "dash_iso_examples: private repo is checked out but {} is missing",
            dir.display()
        );
    }
}

/// `(periods, adaptation_sets, representations)` counted straight from the XML.
fn independent_counts(xml: &str) -> (usize, usize, usize) {
    let mut reader = Reader::from_str(xml);
    let (mut periods, mut sets, mut reps) = (0, 0, 0);
    loop {
        match reader.read_event().expect("well-formed XML") {
            Event::Start(e) | Event::Empty(e) => match e.name().as_ref() {
                "Period" => periods += 1,
                "AdaptationSet" => sets += 1,
                "Representation" => reps += 1,
                _ => {}
            },
            Event::Eof => break,
            _ => {}
        }
    }
    (periods, sets, reps)
}

fn examples() -> Option<Vec<(String, String)>> {
    let dir = schema_dir()?;
    let mut out = Vec::new();
    for entry in std::fs::read_dir(&dir).expect("read schema dir") {
        let path = entry.expect("dir entry").path();
        if path.extension().and_then(|e| e.to_str()) == Some("mpd") {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            out.push((name, std::fs::read_to_string(&path).expect("read example")));
        }
    }
    out.sort();
    Some(out)
}

#[test]
fn every_supported_iso_example_parses_with_the_independent_element_counts() {
    let Some(all) = examples() else { return };
    assert!(
        all.len() >= 40,
        "expected the 41 ISO examples, found {}",
        all.len()
    );
    let mut checked = 0;
    for (name, xml) in &all {
        let mpd = Mpd::parse_with(xml.as_bytes(), &test_harness::limits::dash())
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let (periods, sets, reps) = independent_counts(xml);
        let got_sets: usize = mpd.periods.iter().map(|p| p.adaptation_sets.len()).sum();
        let got_reps: usize = mpd
            .periods
            .iter()
            .flat_map(|p| &p.adaptation_sets)
            .map(|a| a.representations.len())
            .sum();
        assert_eq!(mpd.periods.len(), periods, "{name}: Period count");
        assert_eq!(got_sets, sets, "{name}: AdaptationSet count");
        assert_eq!(got_reps, reps, "{name}: Representation count");
        checked += 1;
    }
    assert!(checked >= 40, "only {checked} examples were checked");
}

#[test]
fn the_sixth_edition_pattern_example_plans_the_durations_its_pattern_states() {
    let Some(all) = examples() else { return };
    let (_, xml) = all
        .iter()
        .find(|(n, _)| n == "example_G27.mpd")
        .expect("example_G27.mpd in the corpus");
    let mpd = Mpd::parse_with(xml.as_bytes(), &test_harness::limits::dash()).expect("parse");
    let plan = plan_representation(&mpd, RepRef::at(0, 0, 0), &PlanOptions::new(ADDRESS_BOUNDS))
        .expect("plan")
        .plan;

    let pattern_runs: Vec<(u64, u64)> = [
        (176_640, 0),
        (180_480, 10),
        (176_640, 1),
        (180_480, 10),
        (176_640, 1),
        (180_480, 4),
    ]
    .into_iter()
    .map(|(d, r)| (d, r + 1))
    .collect();
    let durations: Vec<u64> = pattern_runs
        .iter()
        .flat_map(|&(d, n)| std::iter::repeat_n(d, usize::try_from(n).unwrap()))
        .collect();
    assert_eq!(durations.len(), 32);
    let entry = 3;
    let segments: Vec<_> = plan.iter().collect();
    assert_eq!(segments.len(), 165);
    let mut time = 546_975_158;
    for (i, seg) in segments.iter().enumerate() {
        let d = durations[(entry + i) % durations.len()];
        assert_eq!(seg.duration_ticks, d, "segment {i} duration");
        assert_eq!(seg.time_ticks, time, "segment {i} time");
        time += d;
    }
    assert_eq!(segments[0].number, 817_472_154);
}

const ADDRESS_BOUNDS: dash_runtime::limits::AddressBounds =
    dash_runtime::limits::AddressBounds::for_profile(broadcast_core::Profile::Headend)
        .with_max_timeline_segments(1_000_000)
        .with_max_base_candidates(64);
