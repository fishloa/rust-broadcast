#![cfg(feature = "std")]

use broadcast_core::timescale::Timescale;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use test_harness::collect::Collected as Media;
use transmux::TrackId;
use transmux::dash::{
    Addressing, ContentProtectionSystem, DashPackager, TrackSegments, TrickModeAdaptationSet,
    TrickModeRepr,
};
use transmux::ll_dash::UTCTIMING_HTTP_HEAD_2014;

fn timescale(value: u32) -> Timescale {
    Timescale::try_new(value).expect("a non-zero timescale")
}

fn fixtures() -> PathBuf {
    test_fixtures::root()
}

fn media() -> Media {
    let ts = fs::read(fixtures().join("ts/h264-aac.ts")).expect("ts fixture");
    test_harness::collect::media_from_ts(&ts[..]).expect("demux")
}

fn four_audio_media() -> Media {
    let mut tracks = Vec::new();
    for rel in [
        "ts/h264-aac.ts",
        "ts/dolby/ac3.ts",
        "ts/dts/dts-core.ts",
        "ts/legacy/mpeg2-mp2.ts",
    ] {
        let bytes = test_fixtures::read(rel);
        let m = test_harness::collect::media_from_ts(&bytes).expect("demux");
        tracks.extend(m.tracks);
    }
    for (i, t) in tracks.iter_mut().enumerate() {
        t.spec.track_id = TrackId::new((i + 1) as u32);
    }
    Media::new(tracks, timescale(90_000))
}

fn timeline_segments(media: &Media) -> Vec<TrackSegments> {
    media
        .tracks
        .iter()
        .map(|t| TrackSegments {
            track_id: t.spec.track_id,
            durations: vec![180_000, 180_000, 180_000, 90_000, 45_000],
        })
        .collect()
}

fn validate(schema: &Path, name: &str, mpd: &str) {
    if let Err(e) = test_fixtures::process::xsd::validate(schema, name, mpd) {
        panic!("xmllint rejected {name}:\n{e}");
    }
}

#[test]
fn dash_mpds_validate_against_iso_schema() {
    let Some(schema) = test_fixtures::process::xsd::dash_mpd_schema("dash_mpds_validate") else {
        return;
    };

    let media = media();
    let kid = [
        0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff,
        0x00,
    ];

    let variants: Vec<(&str, DashPackager)> = vec![
        (
            "default",
            DashPackager::new(core::time::Duration::from_secs(2)),
        ),
        (
            "dynamic",
            DashPackager {
                dynamic: true,
                availability_start_time: Some("2026-01-01T00:00:00Z".into()),
                publish_time: Some("2026-01-01T00:00:00Z".into()),
                ..DashPackager::new(core::time::Duration::from_secs(2))
            },
        ),
        (
            "timeline",
            DashPackager {
                addressing: Addressing::Timeline,
                segments: timeline_segments(&media),
                ..DashPackager::new(core::time::Duration::from_secs(2))
            },
        ),
        (
            "protected",
            DashPackager {
                content_protection: vec![ContentProtectionSystem {
                    scheme_id_uri: "urn:mpeg:dash:mp4protection:2011".to_string(),
                    value: Some("cenc".to_string()),
                    default_kid: Some(kid),
                    pssh: None,
                }],
                ..DashPackager::new(core::time::Duration::from_secs(2))
            },
        ),
        (
            "trick",
            DashPackager {
                trick_mode: Some(TrickModeAdaptationSet {
                    id: 7,
                    main_adaptation_set_id: 0,
                    max_playout_rate: 8,
                    repr: TrickModeRepr {
                        id: "trick-repr-0".into(),
                        codecs: "avc1.64001e".into(),
                        bandwidth: 150_000,
                        width: Some(320),
                        height: Some(180),
                        timescale: timescale(90000),
                        total_duration: 900000,
                    },
                }),
                ..DashPackager::new(core::time::Duration::from_secs(2))
            },
        ),
    ];
    for (name, pkg) in variants {
        let log = crate::packagers::log(&media);
        let mpd = crate::packagers::dash_with(&pkg, &media, &log)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        validate(&schema, &format!("dash-{name}"), &mpd);
    }

    let plain = crate::ll_packager::ll_packager(
        Duration::from_secs(2),
        Duration::from_millis(500),
        Duration::from_secs(3),
    );
    let rate = crate::ll_packager::ll_packager(
        Duration::from_secs(4),
        Duration::from_secs(1),
        Duration::from_secs(5),
    )
    .with_playback_rate(0.96, 1.04);
    let utc = crate::ll_packager::ll_packager(
        Duration::from_secs(2),
        Duration::from_millis(500),
        Duration::from_secs(3),
    )
    .with_utc_timing(UTCTIMING_HTTP_HEAD_2014, "https://time.example/x?a=1&b=2");
    let mut timeline = crate::ll_packager::ll_packager(
        Duration::from_secs(2),
        Duration::from_millis(500),
        Duration::from_secs(3),
    );
    timeline.base.addressing = Addressing::Timeline;
    timeline.base.segments = timeline_segments(&media);
    for (name, pkg) in [
        ("plain", plain),
        ("rate", rate),
        ("utc", utc),
        ("timeline", timeline),
    ] {
        let log = crate::packagers::log(&media);
        let mpd = crate::packagers::ll_dash_with(&pkg, &media, &log)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        validate(&schema, &format!("lldash-{name}"), &mpd);
    }
}

use quick_xml::Reader;
use quick_xml::events::Event;
use std::time::Duration;

fn adaptation_set_ids(mpd: &str) -> Vec<String> {
    let mut reader = Reader::from_str(mpd);
    let mut ids = Vec::new();
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) if e.name().as_ref() == "AdaptationSet" => {
                for a in e.attributes().flatten() {
                    if a.key.as_ref() == "id" {
                        ids.push(a.value.to_string());
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(_) => break,
            _ => {}
        }
    }
    ids
}

#[test]
fn adaptation_set_ids_are_unsigned_integers_and_unique() {
    let media = media();
    let mpd = crate::packagers::dash(
        &DashPackager::new(core::time::Duration::from_secs(2)),
        &media,
    )
    .unwrap();
    let ids = adaptation_set_ids(&mpd);
    assert!(!ids.is_empty());
    let mut seen = HashSet::new();
    for id in &ids {
        assert!(
            id.chars().all(|c| c.is_ascii_digit()),
            "not unsigned int: {id}"
        );
        assert!(seen.insert(id.clone()), "duplicate id: {id}");
    }
}

#[test]
fn trick_mode_supplemental_property_references_existing_set() {
    let media = media();
    let pkg = DashPackager {
        trick_mode: Some(TrickModeAdaptationSet {
            id: 7,
            main_adaptation_set_id: 0,
            max_playout_rate: 8,
            repr: TrickModeRepr {
                id: "trick-repr-0".into(),
                codecs: "avc1.64001e".into(),
                bandwidth: 150_000,
                width: Some(320),
                height: Some(180),
                timescale: timescale(90000),
                total_duration: 900000,
            },
        }),
        ..DashPackager::new(core::time::Duration::from_secs(2))
    };
    let mpd = crate::packagers::dash(&pkg, &media).unwrap();

    let mut reader = Reader::from_str(&mpd);
    let mut trick_id: Option<String> = None;
    let mut prop_value: Option<String> = None;
    let mut in_trick = false;
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => {
                if e.name().as_ref() == "AdaptationSet" {
                    let is_trick = e
                        .attributes()
                        .flatten()
                        .any(|a| a.key.as_ref() == "maxPlayoutRate");
                    if is_trick {
                        in_trick = true;
                        trick_id = e
                            .attributes()
                            .flatten()
                            .find(|a| a.key.as_ref() == "id")
                            .map(|a| a.value.to_string());
                    }
                }
                if e.name().as_ref() == "SupplementalProperty" && in_trick {
                    prop_value = e
                        .attributes()
                        .flatten()
                        .find(|a| a.key.as_ref() == "value")
                        .map(|a| a.value.to_string());
                }
            }
            Ok(Event::End(e)) if e.name().as_ref() == "AdaptationSet" => in_trick = false,
            Ok(Event::Eof) => break,
            Err(_) => break,
            _ => {}
        }
    }
    let ids = adaptation_set_ids(&mpd);
    assert!(ids.contains(&prop_value.clone().unwrap()));
    assert_eq!(trick_id.as_deref(), Some("7"));
    assert_eq!(prop_value.as_deref(), Some("0"));
}

#[test]
fn trick_mode_distinct_values() {
    let media = four_audio_media();
    let pkg = DashPackager {
        trick_mode: Some(TrickModeAdaptationSet {
            id: 7,
            main_adaptation_set_id: 3,
            max_playout_rate: 8,
            repr: TrickModeRepr {
                id: "trick-repr-0".into(),
                codecs: "avc1.64001e".into(),
                bandwidth: 150_000,
                width: Some(320),
                height: Some(180),
                timescale: timescale(90000),
                total_duration: 900000,
            },
        }),
        ..DashPackager::new(core::time::Duration::from_secs(2))
    };
    let mpd = crate::packagers::dash(&pkg, &media).unwrap();

    let mut reader = Reader::from_str(&mpd);
    let mut trick_id: Option<String> = None;
    let mut prop_value: Option<String> = None;
    let mut in_trick = false;
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => {
                if e.name().as_ref() == "AdaptationSet" {
                    let is_trick = e
                        .attributes()
                        .flatten()
                        .any(|a| a.key.as_ref() == "maxPlayoutRate");
                    if is_trick {
                        in_trick = true;
                        trick_id = e
                            .attributes()
                            .flatten()
                            .find(|a| a.key.as_ref() == "id")
                            .map(|a| a.value.to_string());
                    }
                }
                if e.name().as_ref() == "SupplementalProperty" && in_trick {
                    prop_value = e
                        .attributes()
                        .flatten()
                        .find(|a| a.key.as_ref() == "value")
                        .map(|a| a.value.to_string());
                }
            }
            Ok(Event::End(e)) if e.name().as_ref() == "AdaptationSet" => in_trick = false,
            Ok(Event::Eof) => break,
            Err(_) => break,
            _ => {}
        }
    }
    assert_eq!(trick_id.as_deref(), Some("7"));
    assert_eq!(prop_value.as_deref(), Some("3"));
}

#[test]
fn trick_mode_dangling_reference_errors() {
    let media = media();
    let pkg = DashPackager {
        trick_mode: Some(TrickModeAdaptationSet {
            id: 7,
            main_adaptation_set_id: 999,
            max_playout_rate: 8,
            repr: TrickModeRepr {
                id: "trick-repr-0".into(),
                codecs: "avc1.64001e".into(),
                bandwidth: 150_000,
                width: Some(320),
                height: Some(180),
                timescale: timescale(90000),
                total_duration: 900000,
            },
        }),
        ..DashPackager::new(core::time::Duration::from_secs(2))
    };
    let err = crate::packagers::dash(&pkg, &media).unwrap_err();
    assert!(
        matches!(
            err,
            transmux::Error::TrickModeMainAdaptationSetNotFound {
                trick_adaptation_set_id: 7,
                main_adaptation_set_id: 999,
                ..
            }
        ),
        "got: {err:?}"
    );
}

// ── Issue #4154: a break becomes a Period, and the MPD still validates ─────

/// A timeline break slices the log into periods: each closes with a duration,
/// the next starts where it closed, and its `presentationTimeOffset` maps the
/// continuing media clock onto the presentation timeline. The result must
/// still validate against the ISO schema.
#[test]
fn a_multi_period_mpd_validates_and_closes_each_period() {
    use transmux::Segmenter;
    use transmux::mux_stage::MuxOutput;
    use transmux::segment_log::{LogCapacity, SegmentSummaryLog};

    let Some(schema) = test_fixtures::process::xsd::dash_mpd_schema("dc1_multi_period") else {
        return;
    };
    let two = crate::discontinuity::forward();
    let specs: Vec<_> = two.media.tracks.iter().map(|t| t.spec.clone()).collect();
    let mut segmenter = Segmenter::new(
        specs.clone(),
        timescale(1000),
        core::time::Duration::from_secs(2),
        test_harness::pending_limits(),
    )
    .expect("segmenter");
    let outputs = crate::discontinuity::drive_fixed(&mut segmenter, &two, None)
        .expect("a forward break is expressible");
    let mut log = SegmentSummaryLog::with_capacity(LogCapacity::Unbounded);
    for output in outputs {
        if let MuxOutput::Segment(segment) = output {
            log.push(&segment).expect("summary");
        }
    }
    assert!(
        log.period_boundaries().len() >= 2,
        "the break recorded a per-track period boundary"
    );
    let xml = DashPackager::new(core::time::Duration::from_secs(2))
        .render(&specs, &log)
        .expect("render the multi-period MPD");
    validate(&schema, "dc1-multi-period.mpd", &xml);

    let mpd = broadcast_dash::Mpd::parse(xml.as_bytes(), &test_harness::limits::dash())
        .expect("the MPD parses");
    assert!(
        mpd.periods.len() >= 2,
        "the break opens a new Period:\n{xml}"
    );
    let mut expected = std::time::Duration::ZERO;
    let mut previous_offset = None;
    let mut previous_number = None;
    for (index, period) in mpd.periods.iter().enumerate() {
        assert_eq!(
            period.start,
            Some(expected),
            "period {index} starts where the last closed"
        );
        let duration = period
            .duration
            .unwrap_or_else(|| panic!("period {index} states a duration"));
        expected += duration;
        let template = period
            .adaptation_sets
            .iter()
            .flat_map(|set| &set.representations)
            .find_map(|representation| representation.segment.template.as_ref())
            .expect("a Representation template");
        let offset = template
            .multi
            .base
            .presentation_time_offset
            .unwrap_or_else(|| panic!("period {index} states a presentationTimeOffset"));
        let number = template
            .multi
            .start_number
            .unwrap_or_else(|| panic!("period {index} states a startNumber"));
        if index == 0 {
            assert_eq!(offset, 0, "the first Period starts at media zero");
        } else {
            assert!(
                offset > previous_offset.expect("a prior offset"),
                "period {index}'s offset advances: {offset}"
            );
            assert!(
                number > previous_number.expect("a prior startNumber"),
                "period {index}'s startNumber advances"
            );
        }
        previous_offset = Some(offset);
        previous_number = Some(number);
    }
}
