#[cfg(test)]
mod track_id_allocation_tests {
    use crate::client::engine::*;

    #[test]
    fn two_same_identity_lanes_get_unique_bases() {
        let mut track_ids: BTreeMap<TrackIdentity, (u32, u32)> = BTreeMap::new();
        let mut next = 1u32;
        let mut used = Vec::new();
        let id = TrackIdentity {
            kind: SetClass::Audio,
            set_id: None,
            group: None,
            lang: Some("en".to_string()),
            roles: Vec::new(),
        };
        let a = allocate_track_base(&mut track_ids, &mut next, &mut used, id.clone(), 1);
        let b = allocate_track_base(&mut track_ids, &mut next, &mut used, id, 1);
        assert_ne!(a, b, "duplicate base for two lanes with equal identity");
    }

    #[test]
    fn growing_identity_does_not_overlap_neighbor() {
        let mut track_ids: BTreeMap<TrackIdentity, (u32, u32)> = BTreeMap::new();
        let mut next = 1u32;
        let mut used = Vec::new();
        let a = TrackIdentity {
            kind: SetClass::Video,
            set_id: None,
            group: None,
            lang: None,
            roles: Vec::new(),
        };
        let b = TrackIdentity {
            kind: SetClass::Audio,
            set_id: None,
            group: None,
            lang: Some("en".to_string()),
            roles: Vec::new(),
        };
        // Period 1: A has 1 track.
        let a1 = allocate_track_base(&mut track_ids, &mut next, &mut used, a.clone(), 1);
        // B allocated in between.
        let b1 = allocate_track_base(&mut track_ids, &mut next, &mut used, b.clone(), 1);
        // Period 2: A needs 2 tracks; used reset for the new Period.
        let mut used2 = Vec::new();
        let a2 = allocate_track_base(&mut track_ids, &mut next, &mut used2, a.clone(), 2);
        // All allocated ids unique.
        let mut ids = std::collections::BTreeSet::new();
        ids.insert(a1);
        ids.insert(b1);
        ids.insert(a2);
        ids.insert(a2 + 1);
        assert_eq!(ids.len(), 4, "range overlap or duplicate ids");
    }

    fn video(set_id: u64) -> TrackIdentity {
        TrackIdentity {
            kind: SetClass::Video,
            set_id: Some(set_id),
            group: None,
            lang: None,
            roles: Vec::new(),
        }
    }

    fn audio(set_id: u64) -> TrackIdentity {
        TrackIdentity {
            kind: SetClass::Audio,
            set_id: Some(set_id),
            group: None,
            lang: None,
            roles: Vec::new(),
        }
    }

    #[test]
    fn renumbered_periods_keep_the_identity_map_bounded_and_ids_unique_per_kind() {
        let mut track_ids: BTreeMap<TrackIdentity, (u32, u32)> = BTreeMap::new();
        let mut next = 1u32;
        let mut owner: BTreeMap<u32, SetClass> = BTreeMap::new();
        let mut previous: Vec<TrackIdentity> = Vec::new();
        let mut peak = 0usize;
        for period in 0..200u64 {
            let current = vec![video(period), audio(period)];
            let mut used = Vec::new();
            for identity in &current {
                let base =
                    allocate_track_base(&mut track_ids, &mut next, &mut used, identity.clone(), 1);
                let kind = owner.entry(base).or_insert(identity.kind);
                assert_eq!(*kind, identity.kind, "id {base} announced for two kinds");
            }
            prune_track_ids(&mut track_ids, current.iter().chain(previous.iter()));
            peak = peak.max(track_ids.len());
            previous = current;
        }
        assert!(peak <= 4, "identity map grew to {peak}");
        assert_eq!(next, 401, "ids must stay monotonic, never recycled");
    }
}

#[cfg(test)]
mod fault_label_tests {
    use crate::address::AddressError;
    use crate::address::PlanError;
    use crate::client::engine::{address_name, plan_error_name, ranges_overlap};
    use broadcast_dash::error::Unsupported;
    use broadcast_dash::inherit::InheritError;
    use broadcast_dash::template::TemplateFault;

    fn transmux_error() -> transmux::Error {
        transmux::Error::InvalidValue(broadcast_core::error::InvalidValue::new(
            "field", 0, "reason",
        ))
    }

    #[test]
    fn every_addressing_fault_has_its_stable_label() {
        let cases: Vec<(AddressError, &'static str)> = vec![
            (
                AddressError::InvalidTemplate {
                    template: "t".to_owned(),
                    fault: TemplateFault::UnknownIdentifier,
                },
                "invalid_template",
            ),
            (
                AddressError::MissingTemplateValue {
                    template: "t".to_owned(),
                    which: "number",
                },
                "missing_template_value",
            ),
            (AddressError::Unsupported(Unsupported::DataUrl), "data_url"),
            (AddressError::MissingMediaTemplate, "missing_media_template"),
            (AddressError::MissingDuration, "missing_duration"),
            (
                AddressError::TimelineNotIncreasing { t: 1, floor: 2 },
                "timeline_not_increasing",
            ),
            (
                AddressError::NumberNotIncreasing { n: 1, expected: 2 },
                "number_not_increasing",
            ),
            (AddressError::ZeroSegmentDuration, "zero_segment_duration"),
            (
                AddressError::TimelineTooLong { count_hint: 9 },
                "timeline_too_long",
            ),
            (
                AddressError::ListTimelineMismatch {
                    urls: 1,
                    segments: 2,
                },
                "list_timeline_mismatch",
            ),
            (AddressError::Sidx(transmux_error()), "bad_sidx"),
            (AddressError::Overflow, "overflow"),
            (AddressError::IndexRequired, "index_required"),
            (AddressError::EmptySegmentUrl, "empty_segment_url"),
            (AddressError::UnsupportedFeature, "unsupported_feature"),
        ];
        for (error, label) in cases {
            assert_eq!(address_name(&error), label, "{error:?}");
        }
    }

    #[test]
    fn every_planning_fault_has_its_stable_label() {
        assert_eq!(
            plan_error_name(&PlanError::NoSuchRepresentation),
            "no_such_representation"
        );
        assert_eq!(
            plan_error_name(&PlanError::Inherit(InheritError::TemplateAndList)),
            "inherit"
        );
        assert_eq!(
            plan_error_name(&PlanError::Address(AddressError::Overflow)),
            "overflow"
        );
        assert_eq!(
            plan_error_name(&PlanError::PeriodUnresolved),
            "period_unresolved"
        );
        assert_eq!(
            plan_error_name(&PlanError::MissingAvailabilityStartTime),
            "missing_availability_start_time"
        );
    }

    #[test]
    fn the_remembered_deliveries_stay_at_the_callers_cap() {
        const CAP: usize = 7;
        let mut dash = crate::client::test_support::dash_config();
        dash.max_remembered_done = CAP;
        let mut c =
            crate::client::engine::DashClient::new(crate::client::engine::DashClientConfig::new(
                url::Url::parse("http://dash.test/manifest.mpd").unwrap(),
                dash,
                (crate::client::test_support::pull_limits())
                    .with_max_queued_output_bytes(core::num::NonZeroUsize::MAX),
            ));
        for n in 0..(CAP as u64 + 100) {
            c.mark_done(crate::client::engine::ResourceId::Segment {
                rep: crate::client::engine::RepId(0),
                number: n,
            });
        }
        assert_eq!(c.remembered_done.len(), CAP);
        assert_eq!(c.done.len(), CAP);
        assert_eq!(c.state_size().done, CAP);
    }

    #[test]
    fn adjacent_byte_ranges_do_not_overlap() {
        assert!(ranges_overlap(0, 10, 5, 10));
        assert!(ranges_overlap(5, 10, 0, 10));
        assert!(ranges_overlap(0, 10, 0, 10));
        assert!(!ranges_overlap(0, 10, 10, 10), "touching, not overlapping");
        assert!(!ranges_overlap(10, 10, 0, 10));
        assert!(!ranges_overlap(0, 10, 20, 5));
        assert!(!ranges_overlap(0, 0, 0, 0), "two empty ranges");
    }
}

#[cfg(test)]
mod boundary_tests {
    use std::collections::BTreeSet;

    use crate::client::engine::{BoundaryKey, boundary_key, retain_current_boundaries};
    use crate::selection::RepRef;

    const REFRESHES: u64 = 100_000;

    fn rep(period: usize) -> RepRef {
        RepRef {
            period,
            set: 0,
            rep: 0,
        }
    }

    #[test]
    fn a_standing_gap_in_a_sliding_window_keeps_the_reported_set_at_one_key() {
        let at = rep(0);
        let mut reported: BTreeSet<BoundaryKey> = BTreeSet::new();
        let mut peak = 0;
        for refresh in 0..REFRESHES {
            let index = 50u64.saturating_sub(refresh % 50);
            let current: BTreeSet<BoundaryKey> = [boundary_key(at, index + refresh, 90_000)]
                .into_iter()
                .collect();
            retain_current_boundaries(&mut reported, at, &current);
            reported.extend(current);
            peak = peak.max(reported.len());
        }
        assert_eq!(peak, 1);
    }

    #[test]
    fn another_representations_reports_are_left_alone() {
        let mut reported: BTreeSet<BoundaryKey> = [
            boundary_key(rep(1), 3, 90_000),
            boundary_key(rep(0), 4, 90_000),
        ]
        .into_iter()
        .collect();
        retain_current_boundaries(&mut reported, rep(0), &BTreeSet::new());
        assert_eq!(
            reported.into_iter().collect::<Vec<_>>(),
            vec![boundary_key(rep(1), 3, 90_000)]
        );
    }
}

#[cfg(test)]
mod trim_window_tests {
    use crate::client::engine::*;

    fn sample(pts: u64, sync: bool) -> transmux::Sample {
        let pts = i64::try_from(pts).unwrap();
        transmux::Sample::new(vec![0; 4], Some(pts), Some(pts), Some(1000), sync).unwrap()
    }

    #[test]
    fn trim_keeps_the_sync_sample_before_the_window_start() {
        let mut samples = vec![sample(0, false), sample(2_000, true), sample(4_000, false)];
        let trimmed = trim_to_window(&mut samples, 1_000, 0, Some(2_500_000), None);

        let times = samples
            .iter()
            .map(|s| s.timing.unwrap().pts().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(times, vec![2_000, 4_000]);
        assert_eq!(trimmed.present_from, Some(2_500));
        assert!(!trimmed.cut);
    }
}

#[cfg(test)]
mod import_fallback_tests {
    use crate::client::engine::*;
    use broadcast_core::ParseWith;
    use broadcast_dash::Mpd;
    use url::Url;

    fn mpd(text: &str) -> Mpd {
        Mpd::parse_with(
            text.as_bytes(),
            &broadcast_dash::limits::Limits::for_profile(broadcast_core::Profile::Server),
        )
        .expect("MPD")
    }

    #[test]
    fn a_failed_merge_falls_back_to_the_linked_period() {
        let mut client = DashClient::new(DashClientConfig::new(
            Url::parse("http://dash.test/list.mpd").unwrap(),
            crate::client::test_support::dash_config(),
            crate::client::test_support::pull_limits(),
        ));
        client.mpd = Some(mpd(
            "<MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" type=\"list\" minBufferTime=\"PT1S\"><Period id=\"regular\" start=\"PT0S\" duration=\"PT3S\"><AdaptationSet mimeType=\"video/mp4\"><SegmentTemplate timescale=\"1\" duration=\"2\" startNumber=\"1\" initialization=\"i.mp4\" media=\"$Number$.m4s\"/><Representation id=\"v\" bandwidth=\"1\" codecs=\"avc1.4d400d\"/></AdaptationSet></Period><Period id=\"linked\" start=\"PT3S\" duration=\"PT3S\"><ImportedMPD>ad.mpd</ImportedMPD></Period></MPD>",
        ));
        let id = 1;
        client.pending_imports.push(PendingImport {
            id,
            period: 1,
            url: Url::parse("http://dash.test/ad.mpd").unwrap(),
            ready_us: 0,
        });
        let import = "<MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" type=\"static\" minBufferTime=\"PT1S\" mediaPresentationDuration=\"PT3S\"><Period id=\"ad\" start=\"PT0S\"/></MPD>";
        client
            .on_imported_mpd_with(id, import.as_bytes(), None, Instant::ZERO)
            .unwrap();
        let periods = &client.mpd.as_ref().unwrap().periods;
        assert_eq!(periods.len(), 1, "the unresolved Linked Period was kept");
        assert_eq!(periods[0].id.as_deref(), Some("regular"));
    }
}

#[cfg(test)]
mod counterpart_tests {
    use crate::client::engine::*;

    const AUDIO_EN: u64 = 2;
    const AUDIO_FR: u64 = 3;
    const VIDEO: u64 = 1;
    const EN_END: i128 = 12_000_000;
    const FR_END: i128 = 15_000_000;
    const VIDEO_END: i128 = 16_000_000;

    fn ends() -> Vec<(SetClass, Option<u64>, i128)> {
        vec![
            (SetClass::Video, Some(VIDEO), VIDEO_END),
            (SetClass::Audio, Some(AUDIO_EN), EN_END),
            (SetClass::Audio, Some(AUDIO_FR), FR_END),
        ]
    }

    #[test]
    fn same_kind_lanes_continue_from_their_associated_lane() {
        let ends = ends();
        assert_eq!(
            counterpart_end(&ends, SetClass::Audio, Some(AUDIO_EN)),
            Some(EN_END)
        );
        assert_eq!(
            counterpart_end(&ends, SetClass::Audio, Some(AUDIO_FR)),
            Some(FR_END)
        );
        assert_eq!(
            counterpart_end(&ends, SetClass::Video, Some(VIDEO)),
            Some(VIDEO_END)
        );
    }

    #[test]
    fn an_unassociated_lane_among_several_of_its_kind_starts_new() {
        let ends = ends();
        assert_eq!(counterpart_end(&ends, SetClass::Audio, Some(9)), None);
        assert_eq!(counterpart_end(&ends, SetClass::Audio, None), None);
    }

    #[test]
    fn the_only_lane_of_a_kind_is_the_counterpart_without_an_id_match() {
        let ends = ends();
        assert_eq!(
            counterpart_end(&ends, SetClass::Video, Some(9)),
            Some(VIDEO_END)
        );
        assert_eq!(
            counterpart_end(&ends, SetClass::Video, None),
            Some(VIDEO_END)
        );
        assert_eq!(counterpart_end(&[], SetClass::Video, None), None);
    }
}
