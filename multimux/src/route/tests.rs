#[cfg(all(test, feature = "whip", feature = "whep"))]
mod program_registry_tests {
    //! Coverage for `RouteHandle::publish_program`/`resolve_program` (issue
    //! #805 task 1) and the per-program `ProgramServing` bundle (issue #805
    //! task 6). Each `MUTATION VERIFIED` doc comment below records a real
    //! edit made to `route.rs`'s production code, a re-run of that specific
    //! test to confirm the named assertion failed with the stated
    //! actual-vs-expected values, and the subsequent revert.

    use super::super::*;

    use crate::testutil::video_spec;
    use test_harness::values::nz;

    /// A minimal standalone `Trunk`, distinct in identity from any other
    /// call's — every ring capacity is `1` since these tests never publish
    /// samples/segments/parts/events, only check `Arc` identity through the
    /// registry.
    fn test_trunk() -> Arc<Trunk> {
        Trunk::new(
            crate::source::base_trunk_config()
                .with_timed_capacity(nz(1))
                .with_sparse_capacity(nz(1))
                .with_segment_capacity(nz(1))
                .with_event_capacity(nz(1))
                .with_part_capacity(nz(1)),
        )
    }

    /// The archive floor is a Media Sequence Number, and a floor past the
    /// `u32` sequence domain clamps instead of wrapping.
    #[test]
    fn an_archive_floor_is_a_media_sequence_number() {
        let floored = RouteHandle::new(RouteConfig::default())
            .with_archive_floor(broadcast_hls::MediaSequence::new(7));
        assert_eq!(
            floored.media_sequence_floors()[&crate::dvr::ProgramArchive::Default],
            7
        );

        let clamped = RouteHandle::new(RouteConfig::default())
            .with_archive_floor(broadcast_hls::MediaSequence::new(u64::MAX));
        assert_eq!(
            clamped.media_sequence_floors()[&crate::dvr::ProgramArchive::Default],
            u32::MAX
        );
    }

    /// MUTATION VERIFIED: changing `publish_program` to insert a
    /// freshly-constructed one-slot-per-ring `Trunk` (every `TrunkConfig` capacity set to
    /// `nz(1)`)-backed bundle instead of the `trunk` argument it was
    /// actually given makes this test fail:
    /// `assert_eq!(Arc::as_ptr(&resolved.trunk()), Arc::as_ptr(&trunk))` fails
    /// (via `ProgramServing::trunk()`), comparing two genuinely different heap
    /// addresses (e.g. `0x1055f3ab0 != 0x1055f4120` — exact addresses vary per
    /// run) because the registry silently bound a different `Trunk` to the
    /// published program. Recompiled and re-run to confirm the failure, then
    /// reverted.
    #[test]
    fn publish_then_resolve_returns_same_trunk() {
        let route = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(4),
        );
        let trunk = test_trunk();
        route.publish_program(ProgramId::new(1), Arc::clone(&trunk));

        match route.resolve_program(ProgramId::new(1)) {
            ProgramResolution::Found(resolved) => {
                assert_eq!(Arc::as_ptr(&resolved.trunk()), Arc::as_ptr(&trunk));
            }
            _ => panic!(
                "expected ProgramResolution::Found for a just-published program, got a variant \
                 that is not Found"
            ),
        }
    }

    /// MUTATION VERIFIED: swapping `resolve_program`'s two `None` arms (so a
    /// miss against an *empty* registry returns `ProgramResolution::NotFound`
    /// and a miss against a *non-empty* registry returns
    /// `ProgramResolution::NotYetAnnounced`) makes this test fail:
    /// `assert!(matches!(result, ProgramResolution::NotYetAnnounced))` fails
    /// because `result` is actually `ProgramResolution::NotFound` — resolving
    /// against a route with zero announced programs must never look like a
    /// permanent 404. Recompiled and re-run to confirm the failure, then
    /// reverted.
    #[test]
    fn resolve_before_any_program_is_not_yet_announced() {
        let route = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(4),
        );
        let result = route.resolve_program(ProgramId::new(1));
        assert!(
            matches!(result, ProgramResolution::NotYetAnnounced),
            "expected NotYetAnnounced with an empty registry"
        );
    }

    /// MUTATION VERIFIED: changing `resolve_program`'s `None` arm to always
    /// return `ProgramResolution::NotYetAnnounced` (dropping the
    /// `programs.is_empty()` check entirely, i.e. `None =>
    /// ProgramResolution::NotYetAnnounced`) makes this test fail:
    /// `assert!(matches!(result, ProgramResolution::NotFound))` fails because
    /// `result` is actually `ProgramResolution::NotYetAnnounced` — a genuine
    /// 404 (an announced route with a different program than the one asked
    /// for) must not be reported as merely "not ready yet". Recompiled and
    /// re-run to confirm the failure, then reverted.
    #[test]
    fn resolve_unknown_program_among_others_is_not_found() {
        let route = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(4),
        );
        route.publish_program(ProgramId::new(1), test_trunk());

        let result = route.resolve_program(ProgramId::new(2));
        assert!(
            matches!(result, ProgramResolution::NotFound),
            "expected NotFound: program 2 was never published, but program 1 was"
        );
    }

    /// MUTATION VERIFIED: replacing `resolve_program`'s `programs.get(&program)`
    /// lookup with a single-program shortcut — `programs.values().next()`
    /// (return whichever entry happens to be first, ignoring `program`
    /// entirely) — makes this test fail:
    /// `assert_eq!(Arc::as_ptr(&second.trunk()), Arc::as_ptr(&trunk_b))` fails,
    /// comparing `trunk_a`'s address against `trunk_b`'s (e.g.
    /// `0x1055f3ab0 != 0x1055f4120`) because the shortcut answers program 2's
    /// request with program 1's `Trunk`. This is exactly the MPTS-readiness
    /// property a single-program-only implementation cannot satisfy.
    /// Recompiled and re-run to confirm the failure, then reverted.
    #[test]
    fn two_programs_resolve_independently_to_different_trunks() {
        let route = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(4),
        );
        let trunk_a = test_trunk();
        let trunk_b = test_trunk();
        route.publish_program(ProgramId::new(1), Arc::clone(&trunk_a));
        route.publish_program(ProgramId::new(2), Arc::clone(&trunk_b));

        let first = match route.resolve_program(ProgramId::new(1)) {
            ProgramResolution::Found(s) => s,
            _ => panic!("expected ProgramResolution::Found for program 1"),
        };
        let second = match route.resolve_program(ProgramId::new(2)) {
            ProgramResolution::Found(s) => s,
            _ => panic!("expected ProgramResolution::Found for program 2"),
        };

        assert_eq!(Arc::as_ptr(&first.trunk()), Arc::as_ptr(&trunk_a));
        assert_eq!(Arc::as_ptr(&second.trunk()), Arc::as_ptr(&trunk_b));
        assert_ne!(Arc::as_ptr(&first.trunk()), Arc::as_ptr(&second.trunk()));
    }

    /// Coverage for issue W7 (second concurrent publisher takes over/freezes
    /// a route): once program 1 is bound to `trunk_a`, a second
    /// `publish_program` call for the same `ProgramId` with a *different*
    /// `Arc` (a second, still-live connection publishing concurrently) must
    /// be rejected outright — the route keeps serving `trunk_a`, not
    /// silently rebound to `trunk_b`.
    #[test]
    fn publish_program_rejects_a_second_concurrent_publisher() {
        let route = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(4),
        );
        let trunk_a = test_trunk();
        let trunk_b = test_trunk();
        route.publish_program(ProgramId::new(1), Arc::clone(&trunk_a));
        route.publish_program(ProgramId::new(1), Arc::clone(&trunk_b));

        match route.resolve_program(ProgramId::new(1)) {
            ProgramResolution::Found(resolved) => {
                assert_eq!(
                    Arc::as_ptr(&resolved.trunk()),
                    Arc::as_ptr(&trunk_a),
                    "a second concurrent publisher must not take over the route"
                );
            }
            _ => panic!("expected ProgramResolution::Found (the first publisher's binding)"),
        }
    }

    /// A route built over a non-finite target duration (one that bypassed
    /// `Config::validate`) must refuse to publish — logging, not panicking
    /// in `ProgramServing::new` — and must give the publish slot back.
    #[test]
    fn publish_program_with_a_zero_target_duration_does_not_panic() {
        let route = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::ZERO)
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(4),
        );
        let trunk = test_trunk();
        route.publish_program(ProgramId::new(1), Arc::clone(&trunk));
        assert!(
            matches!(
                route.resolve_program(ProgramId::new(1)),
                ProgramResolution::NotYetAnnounced | ProgramResolution::NotFound
            ),
            "an unservable route must not publish the program"
        );
        assert!(
            &route.active_publisher.read().is_empty(),
            "the publish slot must be released so a retry can bind"
        );
    }

    /// `release_program` is the counterpart a reaped session's own
    /// driver-backed source calls: once the first publisher's session has
    /// genuinely ended and released its binding, a *new* publisher (a
    /// reconnect, or a backup encoder taking over) may then bind — this is
    /// what stops the second-publisher rejection above from also permanently
    /// wedging the route after the first publisher legitimately disconnects.
    #[test]
    fn release_program_then_publish_lets_a_new_publisher_take_over() {
        let route = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(4),
        );
        let trunk_a = test_trunk();
        let trunk_b = test_trunk();
        route.publish_program(ProgramId::new(1), Arc::clone(&trunk_a));

        route.release_program(ProgramId::new(1), &trunk_a);
        route.publish_program(ProgramId::new(1), Arc::clone(&trunk_b));

        match route.resolve_program(ProgramId::new(1)) {
            ProgramResolution::Found(resolved) => {
                assert_eq!(
                    Arc::as_ptr(&resolved.trunk()),
                    Arc::as_ptr(&trunk_b),
                    "a new publisher must be able to bind once the old one released"
                );
            }
            _ => panic!("expected ProgramResolution::Found (the new publisher's binding)"),
        }
    }

    /// r09-W11 (#1089): a reconnect binds a fresh `Trunk`, which numbers its
    /// segments from 1 again; the replacement origin must continue the
    /// previous origin's Media Sequence Number instead of restarting it
    /// (RFC 8216bis §6.2.2: it MUST NOT decrease).
    #[test]
    fn reconnect_continues_the_media_sequence_number() {
        use hls_runtime::server::{BlockingQuery, DEFAULT_TRACK_ID, HlsBody, HlsRequest};
        use media_plane::egress::{AwaitPolicy, EgressResponse, ServedEgress};

        let info = |seq: u32| {
            transmux::ll_hls::SegmentInfo::new(vec![seq as u8; 8], Duration::from_secs(4), seq)
        };
        let route = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(4),
        );
        let first_trunk = route.publish_new_program(ProgramId::new(1));
        route.add_segment(ProgramId::new(1), info(1)).expect("add");
        route.add_segment(ProgramId::new(1), info(2)).expect("add");
        let before = route.ll_hls(ProgramId::new(1)).expect("origin");
        assert_eq!(before.next_media_sequence().value(), 3);

        route.release_program(ProgramId::new(1), &first_trunk);
        route.publish_new_program(ProgramId::new(1));
        route.add_segment(ProgramId::new(1), info(1)).expect("add");
        let after = route.ll_hls(ProgramId::new(1)).expect("replacement origin");
        // Run 1's open segment (number 3) is skipped: the first segment of the
        // replacement is shown as 4.
        assert_eq!(after.next_media_sequence().value(), 5);

        let playlist = match after.resolve(
            HlsRequest::Playlist {
                track_id: DEFAULT_TRACK_ID,
                query: BlockingQuery::default(),
            },
            stage::Instant::from_nanos(1),
            AwaitPolicy::new(stage::Instant::from_nanos(1_000_000_000)),
        ) {
            EgressResponse::Ready {
                body: HlsBody::Playlist(p),
                ..
            } => p,
            other => panic!("expected a playlist, got {other:?}"),
        };
        assert!(playlist.contains("#EXT-X-MEDIA-SEQUENCE:4\n"), "{playlist}");
        assert!(
            playlist
                .lines()
                .any(|l| l.starts_with("seg-1-") && l.ends_with("-4.m4s")),
            "{playlist}"
        );
    }

    /// The health label is the admin JSON and metric literal an operator
    /// selects on.
    #[test]
    fn health_state_names_are_the_admin_tokens() {
        assert_eq!(HealthState::Connecting.name(), "connecting");
        assert_eq!(HealthState::Live.name(), "live");
        assert_eq!(HealthState::Reconnecting.name(), "reconnecting");
        assert_eq!(HealthState::Failed.name(), "failed");
        assert_eq!(HealthState::Ended.name(), "ended");
    }

    /// The floor a replacement must continue above is the higher of what this
    /// route's origin has shown (the open segment's number included) and what
    /// its archive already held.
    #[test]
    fn media_sequence_floor_covers_the_archive_and_the_origin() {
        let route = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(Duration::from_secs(4))
                .with_window_segments(8),
        )
        .with_dvr(dvr_config(&dvr_test_dir("floor-cover"), Some(0x0601)))
        .with_archive_floor(broadcast_hls::MediaSequence::new(7));
        assert_eq!(
            route.media_sequence_floors(),
            BTreeMap::from([(crate::dvr::ProgramArchive::Default, 7)]),
            "with no program yet, the archive floor is the only floor"
        );
        route.publish_new_service(SPTS_PROGRAM_ID, 0x0601);
        route.publish_new_service(ProgramId::new(2), 1538);
        assert_eq!(
            route.media_sequence_floors(),
            BTreeMap::from([
                (crate::dvr::ProgramArchive::Default, 8),
                (crate::dvr::ProgramArchive::Program(1538), 1)
            ]),
            "each program (with no segments) numbers from 1 above its own archive floor"
        );
    }

    /// Retiring a route fires the token every parked request waits on, so it
    /// is woken and served again against the route now registered under the
    /// name.
    #[test]
    fn retiring_a_route_cancels_its_retired_token() {
        let route = RouteHandle::new(RouteConfig::default());
        let token = route.retired_token();
        assert!(!token.is_cancelled());
        route.retire();
        assert!(token.is_cancelled());
        route.retire();
        assert!(token.is_cancelled(), "retiring twice stays cancelled");
    }

    /// A second concurrent publisher — a different `Trunk` while the active
    /// publisher still holds the program — is rejected: the route keeps
    /// serving the connection it already admitted.
    #[test]
    fn a_rival_publisher_does_not_take_over_the_program() {
        let route = RouteHandle::new(RouteConfig::default());
        let first = test_trunk();
        route.publish_program(ProgramId::new(1), Arc::clone(&first));
        let rival = test_trunk();
        route.publish_program(ProgramId::new(1), Arc::clone(&rival));
        let serving = route.serving(ProgramId::new(1)).expect("program published");
        assert!(
            Arc::ptr_eq(&serving.trunk(), &first),
            "the rival publisher took over a program already being received"
        );
    }

    /// A route that replaces another continues its numbering: its first program's media
    /// sequence number starts above the replaced route's next one, its epoch (DASH start number,
    /// media timeline start) carries on, and the replaced route's own numbering is untouched.
    #[test]
    fn a_replacing_route_continues_the_replaced_routes_numbering() {
        let old = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(4),
        )
        .with_archive_floor(broadcast_hls::MediaSequence::new(41));
        let trunk = test_trunk();
        old.publish_program(SPTS_PROGRAM_ID, Arc::clone(&trunk));
        let old_next = old
            .ll_hls(SPTS_PROGRAM_ID)
            .expect("origin")
            .next_media_sequence()
            .value();
        assert_eq!(old_next, 42);

        let successor = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(4),
        );
        successor.continue_from(&old);
        successor.publish_program(SPTS_PROGRAM_ID, test_trunk());
        let origin = successor.ll_hls(SPTS_PROGRAM_ID).expect("origin");
        assert_eq!(origin.media_sequence_offset(), old_next);
        assert_eq!(origin.next_media_sequence().value(), old_next + 1);
        let (old_epoch, epoch) = (
            old.epoch(SPTS_PROGRAM_ID).expect("old epoch"),
            successor.epoch(SPTS_PROGRAM_ID).expect("epoch"),
        );
        assert_eq!(epoch.first_number, old_epoch.first_number);
        assert_eq!(epoch.presentation_origin, old_epoch.presentation_origin);
        assert!(
            epoch.media_start_ns > 0,
            "the timeline carries on, so the segmenter marks a discontinuity"
        );

        let unrelated = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(4),
        );
        unrelated.publish_program(SPTS_PROGRAM_ID, test_trunk());
        assert_eq!(
            unrelated
                .ll_hls(SPTS_PROGRAM_ID)
                .expect("origin")
                .media_sequence_offset(),
            0,
            "a route that replaces nothing starts from zero"
        );
    }

    /// Audit r07-C5/C2 (#1083): a process restart must not reuse numbers the
    /// DVR archive already holds. With an archive floor the first program's
    /// segments start above it, and a later reconnect continues from whichever
    /// is higher.
    #[test]
    fn archive_floor_lifts_the_first_media_sequence_number() {
        let route = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(4),
        )
        .with_archive_floor(broadcast_hls::MediaSequence::new(41));
        let first = test_trunk();
        route.publish_program(SPTS_PROGRAM_ID, Arc::clone(&first));
        let origin = route.ll_hls(SPTS_PROGRAM_ID).expect("origin");
        // No segment yet: the next one is shown as floor + 1.
        assert_eq!(origin.next_media_sequence().value(), 42);
        assert_eq!(origin.media_sequence_offset(), 41);

        // A reconnect over a fresh Trunk keeps climbing, skipping the old
        // origin's open segment number (42).
        route.release_program(SPTS_PROGRAM_ID, &first);
        route.publish_program(SPTS_PROGRAM_ID, test_trunk());
        let replacement = route.ll_hls(SPTS_PROGRAM_ID).expect("origin");
        assert_eq!(replacement.next_media_sequence().value(), 43);
    }

    /// The names a route's origin advertises (init, segments, parts).
    fn advertised_names(route: &RouteHandle, program: ProgramId) -> Vec<String> {
        use hls_runtime::server::{BlockingQuery, DEFAULT_TRACK_ID, HlsBody, HlsRequest};
        use media_plane::egress::{AwaitPolicy, EgressResponse, ServedEgress};
        let origin = route.ll_hls(program).expect("origin");
        let body = match origin.resolve(
            HlsRequest::Playlist {
                track_id: DEFAULT_TRACK_ID,
                query: BlockingQuery::default(),
            },
            stage::Instant::from_nanos(1),
            AwaitPolicy::new(stage::Instant::from_nanos(1_000_000_000)),
        ) {
            EgressResponse::Ready {
                body: HlsBody::Playlist(p),
                ..
            } => p,
            other => panic!("expected a playlist, got {other:?}"),
        };
        let mut names = Vec::new();
        for line in body.lines() {
            if let Some(at) = line.find("URI=\"") {
                let rest = &line[at + 5..];
                names.push(rest[..rest.find('"').unwrap_or(rest.len())].to_string());
            } else if !line.starts_with('#') && !line.is_empty() {
                names.push(line.to_string());
            }
        }
        names
    }

    /// Issue #2611: a replacement's init generation follows the bytes it is seeded with. An init
    /// identical to the one the replaced route last published stays in that generation (so DASH
    /// keeps one Period); a different one starts the next generation at the replacement's first
    /// segment, which DASH renders as a new Period.
    #[test]
    fn a_replacement_starts_a_new_init_generation_only_when_its_init_differs() {
        let info = |seq: u32, byte: u8| {
            transmux::ll_hls::SegmentInfo::new(vec![byte; 8], Duration::from_secs(4), seq)
                .with_part_count(1)
        };
        let route = || {
            RouteHandle::new(
                RouteConfig::default()
                    .with_target_duration(std::time::Duration::from_secs(4))
                    .with_part_target(std::time::Duration::from_millis(500))
                    .with_window_segments(8),
            )
        };
        let replace = |old_init: Vec<u8>, new_init: Vec<u8>| {
            let old = route();
            old.publish_new_program(ProgramId::new(1));
            old.set_init(ProgramId::new(1), old_init);
            old.add_segment(ProgramId::new(1), info(1, 0x11))
                .expect("add");
            let successor = route();
            successor.continue_from(&old);
            successor.publish_new_program(ProgramId::new(1));
            successor.set_init(ProgramId::new(1), new_init);
            successor
                .add_segment(ProgramId::new(1), info(1, 0x21))
                .expect("add");
            let generation = successor
                .window_segments(ProgramId::new(1))
                .first()
                .map(|segment| segment.init_generation.value());
            (old, successor, generation)
        };

        let (_, _same, generation) = replace(vec![0xA1; 4], vec![0xA1; 4]);
        assert_eq!(
            generation,
            Some(1),
            "identical bytes stay in the generation the viewer already has"
        );
        let init_url = |route: &RouteHandle| {
            advertised_names(route, ProgramId::new(1))
                .into_iter()
                .find(|name| name.starts_with("init"))
                .unwrap_or_else(|| panic!("no init in the playlist"))
        };

        let (old, changed, generation) = replace(vec![0xA1; 4], vec![0xB2; 4]);
        assert_eq!(
            generation,
            Some(2),
            "a different init opens the next generation at the replacement's first segment"
        );
        assert_ne!(
            init_url(&old),
            init_url(&changed),
            "a new generation is a new init URL"
        );
        let urls = advertised_names(&changed, ProgramId::new(1));
        assert_eq!(
            urls.iter().filter(|name| name.starts_with("init")).count(),
            1,
            "one init URL: the first segment after the hand-off: {urls:?}"
        );
    }

    /// **A10-2.** A new init generation begins at the segment the caller names,
    /// not at the trunk's last closed segment: a segment closed but not yet
    /// published (stalled DVR pin) still belongs to the old init.
    #[test]
    fn set_init_from_starts_the_new_init_at_the_named_segment() {
        let info = |seq: u32, byte: u8| {
            transmux::ll_hls::SegmentInfo::new(vec![byte; 8], Duration::from_secs(4), seq)
                .with_part_count(1)
        };
        let route = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(8),
        );
        route.publish_new_program(ProgramId::new(1));
        route.set_init(ProgramId::new(1), vec![0xA1; 4]);
        route
            .add_segment(ProgramId::new(1), info(1, 0x11))
            .expect("add");
        route.set_init_from(
            ProgramId::new(1),
            vec![0xB2; 4],
            media_plane::ids::SegmentSeq::new(3),
        );
        route
            .add_segment(ProgramId::new(1), info(2, 0x12))
            .expect("add");
        route
            .add_segment(ProgramId::new(1), info(3, 0x13))
            .expect("add");
        let names = advertised_names(&route, ProgramId::new(1));
        let maps: Vec<&String> = names.iter().filter(|n| n.starts_with("init")).collect();
        let segment_names: Vec<&String> = names.iter().filter(|n| n.starts_with("seg")).collect();
        assert_eq!(segment_names.len(), 3, "{names:?}");
        let position = |needle: &String| names.iter().position(|n| n == needle);
        let second_init = maps.last().and_then(|m| position(m)).expect("second init");
        assert_eq!(
            position(segment_names[1]).map(|p| p < second_init),
            Some(true),
            "segment 2 must still be served under the first init: {names:?}"
        );
        assert_eq!(
            position(segment_names[2]).map(|p| p > second_init),
            Some(true),
            "segment 3 is the first under the second init: {names:?}"
        );
    }

    /// Audit r09-C2 (#1030), restart with no DVR: a second "process" (a fresh
    /// `RouteHandle` renumbering from 1, with no archive to raise the floor)
    /// advertises none of the names the first one served, so nothing a cache
    /// holds `immutable` is ever reissued for other bytes — even though the
    /// media sequence numbers coincide. Also: the reconnect inside one process
    /// does not reuse the old origin's open segment's parts.
    #[test]
    fn a_restart_without_dvr_and_a_reconnect_never_reuse_an_immutable_name() {
        let info = |seq: u32, byte: u8| {
            transmux::ll_hls::SegmentInfo::new(vec![byte; 8], Duration::from_secs(4), seq)
                .with_part_count(1)
        };
        // "Process" 1: segments 1..=2 served, part 0 of the open segment 3.
        let p1 = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(4),
        );
        let t1 = p1.publish_new_program(ProgramId::new(1));
        p1.set_init(ProgramId::new(1), vec![0xA1; 4]);
        p1.add_segment(ProgramId::new(1), info(1, 0x11))
            .expect("add");
        p1.add_segment(ProgramId::new(1), info(2, 0x12))
            .expect("add");
        p1.add_part(
            ProgramId::new(1),
            transmux::ll_hls::PartInfo::new(
                vec![0x13; 4],
                Duration::from_millis(500),
                3,
                broadcast_hls::PartIndex::new(0),
            )
            .with_independent(true),
        );
        let names1 = advertised_names(&p1, ProgramId::new(1));
        assert!(names1.iter().any(|n| n.starts_with("part-")), "{names1:?}");

        // "Process" 2: same numbers from scratch, different init.
        let p2 = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(4),
        );
        p2.publish_new_program(ProgramId::new(1));
        p2.set_init(ProgramId::new(1), vec![0xB2; 4]);
        p2.add_segment(ProgramId::new(1), info(1, 0x21))
            .expect("add");
        p2.add_segment(ProgramId::new(1), info(2, 0x22))
            .expect("add");
        p2.add_part(
            ProgramId::new(1),
            transmux::ll_hls::PartInfo::new(
                vec![0x23; 4],
                Duration::from_millis(500),
                3,
                broadcast_hls::PartIndex::new(0),
            )
            .with_independent(true),
        );
        let names2 = advertised_names(&p2, ProgramId::new(1));
        for n in &names2 {
            assert!(!names1.contains(n), "{n} advertised by both processes");
        }

        // A reconnect inside process 1: the old open segment (3) and its part
        // are not advertised again, under any name.
        p1.release_program(ProgramId::new(1), &t1);
        p1.publish_new_program(ProgramId::new(1));
        p1.set_init(ProgramId::new(1), vec![0xC3; 4]);
        p1.add_segment(ProgramId::new(1), info(1, 0x31))
            .expect("add");
        p1.add_part(
            ProgramId::new(1),
            transmux::ll_hls::PartInfo::new(
                vec![0x32; 4],
                Duration::from_millis(500),
                2,
                broadcast_hls::PartIndex::new(0),
            )
            .with_independent(true),
        );
        let names3 = advertised_names(&p1, ProgramId::new(1));
        for n in &names3 {
            assert!(!names1.contains(n), "{n} reissued after the reconnect");
        }
        assert!(
            names3.iter().all(|n| !n.contains("-3.")),
            "the old open segment's number 3 was reused: {names3:?}"
        );
    }

    /// `release_program` must be a no-op for a `Trunk` that lost the
    /// take-over race in `publish_program` and so was never actually bound —
    /// otherwise a rejected session's own eventual reap could release the
    /// *surviving* publisher's binding out from under it.
    #[test]
    fn release_program_is_a_noop_for_a_rejected_publisher() {
        let route = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(4),
        );
        let trunk_a = test_trunk();
        let trunk_b = test_trunk();
        route.publish_program(ProgramId::new(1), Arc::clone(&trunk_a));
        route.publish_program(ProgramId::new(1), Arc::clone(&trunk_b)); // rejected

        route.release_program(ProgramId::new(1), &trunk_b);

        match route.resolve_program(ProgramId::new(1)) {
            ProgramResolution::Found(resolved) => {
                assert_eq!(
                    Arc::as_ptr(&resolved.trunk()),
                    Arc::as_ptr(&trunk_a),
                    "releasing a trunk that was never actually bound must not \
                     evict the surviving publisher"
                );
            }
            _ => panic!("expected ProgramResolution::Found (still trunk_a)"),
        }
    }

    fn seg(seq: u32, duration: Duration) -> transmux::ll_hls::SegmentInfo {
        let bytes = crate::testutil::video_segment(seq, duration * (seq - 1), duration);
        transmux::ll_hls::SegmentInfo::new(bytes, duration, seq).with_part_count(1)
    }

    /// **The headline per-program-serving-state test (issue #805 task 6).**
    /// Two programs on one route each get their own init bytes and their own
    /// closed segment — proving the per-program `ProgramServing` bundle is
    /// real, per-`ProgramId` state, not one shared slot that the second
    /// `publish_program` call would silently overwrite (the exact bug the old
    /// single owned-`Trunk`-plus-`ll_hls`/`dash` design could not avoid once
    /// a second program appeared on the same route).
    ///
    /// MUTATION VERIFIED: changing `RouteHandle::set_init` to always resolve
    /// `SPTS_PROGRAM_ID` regardless of the `program` argument passed in (i.e.
    /// `self.serving(SPTS_PROGRAM_ID)` instead of `self.serving(program)`)
    /// makes this test fail — but at the **first** assertion, not the second:
    /// this test uses `ProgramId::new(1)`/`ProgramId::new(2)` (never `ProgramId::new(0)` ==
    /// `SPTS_PROGRAM_ID`), so the mutated `set_init` resolves a program that
    /// was never published at all, and *both* `set_init` calls silently no-op
    /// (logged, not panicking — see this method's own doc). The first
    /// assertion, `assert_eq!(route.init_bytes(program_a),
    /// Some(Bytes::from_static(b"init-1")), "program 1 must serve its own
    /// init bytes")`, is therefore what actually fails: actual `None` vs.
    /// expected `Some(b"init-1")` (verbatim panic: `assertion `left == right`
    /// failed: program 1 must serve its own init bytes / left: None / right:
    /// Some(b"init-1")`) — the second assertion (program 2) never runs.
    /// Recompiled and re-run to confirm this exact failure and which
    /// assertion fires, then reverted.
    #[test]
    fn two_programs_serve_distinct_media() {
        let route = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(1))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(8),
        );
        let program_a = ProgramId::new(1);
        let program_b = ProgramId::new(2);

        route.publish_new_program(program_a);
        route.publish_new_program(program_b);

        route.set_init(program_a, &b"init-1"[..]);
        route.set_init(program_b, &b"init-2"[..]);
        route.set_track_specs(program_a, vec![video_spec(TrackId::new(1))]);
        route.set_track_specs(program_b, vec![video_spec(TrackId::new(2))]);
        route
            .add_segment(program_a, seg(10, Duration::from_secs(2)))
            .expect("add_segment");
        route
            .add_segment(program_b, seg(20, Duration::from_secs(2)))
            .expect("add_segment");
        route
            .add_segment(program_b, seg(21, Duration::from_secs(2)))
            .expect("add_segment");

        assert_eq!(
            route.init_bytes(program_a),
            Some(Bytes::from_static(b"init-1")),
            "program 1 must serve its own init bytes"
        );
        assert_eq!(
            route.init_bytes(program_b),
            Some(Bytes::from_static(b"init-2")),
            "program 2 must serve its own, DISTINCT init bytes"
        );

        let window_a = route.window_segments(program_a);
        let window_b = route.window_segments(program_b);
        assert_eq!(
            window_a
                .iter()
                .map(|s| s.segment_seq.value())
                .collect::<Vec<_>>(),
            vec![10],
            "program 1 must show only its own segment"
        );
        assert_eq!(
            window_b
                .iter()
                .map(|s| s.segment_seq.value())
                .collect::<Vec<_>>(),
            vec![20, 21],
            "program 2 must show only its own (different-count) segments"
        );

        assert_eq!(
            route
                .track_specs(program_a)
                .iter()
                .map(|s| s.track_id)
                .collect::<Vec<_>>(),
            vec![TrackId::new(1)],
            "program 1's own track spec"
        );
        assert_eq!(
            route
                .track_specs(program_b)
                .iter()
                .map(|s| s.track_id)
                .collect::<Vec<_>>(),
            vec![TrackId::new(2)],
            "program 2's own, DIFFERENT track spec"
        );
    }

    /// A request for a program that has never been announced on this route
    /// resolves `NotYetAnnounced` — the wait/503 case — never `NotFound`
    /// (404), matching `crate::http::resolve_route_program`'s mapping. See
    /// `crate::output::hls`'s/`crate::origin::resource`'s own
    /// `*_not_yet_announced_is_503_not_404` tests for the same property
    /// proven through the real HTTP handlers.
    #[test]
    fn unannounced_program_is_not_yet_announced_not_not_found() {
        let route = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(4),
        );
        assert!(matches!(
            route.resolve_program(ProgramId::new(7)),
            ProgramResolution::NotYetAnnounced
        ));
    }

    /// `RouteHandle::name` defaults to the documented sentinel and reflects
    /// whatever `with_name` set.
    #[test]
    fn name_defaults_then_reflects_with_name() {
        let route = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(4),
        );
        assert_eq!(route.name(), DEFAULT_ROUTE_NAME);
        let route = route.with_name("cam1");
        assert_eq!(route.name(), "cam1");
    }

    /// `RouteHandle::add_segment` for a program id that was never published
    /// returns [`AddSegmentError::ProgramNotPublished`] instead of silently
    /// dropping the segment.
    #[test]
    fn add_segment_for_unpublished_program_returns_error() {
        let route = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(4),
        );
        let err = route
            .add_segment(ProgramId::new(9), seg(1, Duration::from_secs(2)))
            .expect_err("add_segment for a never-published program must return an error");
        assert!(matches!(err, AddSegmentError::ProgramNotPublished));
    }

    /// I1: the DVR recorder holds multi-step state; a panic during persist can leave it
    /// disagreeing, so recording must FAIL CLOSED (stop, count it) rather than
    /// keep writing a corrupt archive. `parking_lot` releases the guard without
    /// poisoning, so the safety property is kept by `catch_unwind` in
    /// `poll_dvr_blocking`, not by poisoning.
    ///
    /// Revert-check: remove the `catch_unwind` wrap (persist the recorder
    /// directly) and the panic unwinds out of `poll_dvr`, so the recorder is
    /// never dropped and no counter increments — both assertions fail.
    #[tokio::test]
    async fn a_panicking_dvr_persist_stops_recording_and_counts_it() {
        let tmp = {
            use std::sync::atomic::{AtomicU64, Ordering};
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, Ordering::SeqCst);
            let dir =
                test_fixtures::process::scratch_dir(&format!("multimux-dvr-fail-closed-{}", n));
            let _ = std::fs::create_dir_all(&dir);
            dir
        };
        let dvr_cfg = crate::dvr::DvrConfig {
            enabled: true,
            archive_root: tmp.to_string_lossy().to_string(),
            retention_periods: 5,
            retention_bytes: 0,
            period_duration_secs: 3600,
            overrun: crate::dvr::ArchiveOverrunSerde::Gap,
            dvb_service_id: None,
            ..crate::dvr::DvrConfig::default()
        };
        let route = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(1))
                .with_part_target(std::time::Duration::from_millis(250))
                .with_window_segments(8),
        )
        .with_name("panicking-dvr")
        .with_dvr(dvr_cfg);
        route.publish_new_program(SPTS_PROGRAM_ID);
        route.set_init(SPTS_PROGRAM_ID, vec![0xAA; 4]);

        crate::prometheus::install();
        let route_name = "panicking-dvr";
        let before = dvr_failed_metric(route_name);

        // Arm the injected panic and drive the production entry point.
        let serving = route.serving(SPTS_PROGRAM_ID).expect("program published");
        serving
            .panic_on_persist
            .store(true, std::sync::atomic::Ordering::SeqCst);
        serving.poll_dvr().await;

        assert!(
            serving.dvr.lock().is_none(),
            "a panic during persist must abandon the recorder (fail closed)"
        );
        assert_eq!(
            dvr_failed_metric(route_name),
            before + 1.0,
            "the abandoned recorder must be counted in multimux_dvr_failed_total"
        );

        // A second poll is a no-op (already dropped) — the counter does not
        // climb again, and nothing is written.
        serving.poll_dvr().await;
        assert_eq!(
            dvr_failed_metric(route_name),
            before + 1.0,
            "an already-abandoned recorder must not be counted twice"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    fn archived_periods(root: &std::path::Path) -> usize {
        fn count(dir: &std::path::Path) -> usize {
            std::fs::read_dir(dir)
                .into_iter()
                .flatten()
                .flatten()
                .map(|entry| {
                    let path = entry.path();
                    if path.is_dir() {
                        count(&path)
                    } else {
                        usize::from(path.extension().is_some_and(|e| e == "m4s"))
                    }
                })
                .sum()
        }
        count(root)
    }

    /// An init change with no new closed segment still reaches the recorder
    /// at once (`needs_poll` looks at the init too), and the next segment
    /// opens a new period whose media file starts with the new init.
    #[tokio::test]
    async fn a_dvr_init_change_rolls_the_period_at_the_next_segment() {
        let tmp = dvr_test_dir("init-roll");
        let route = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(1))
                .with_part_target(std::time::Duration::from_millis(250))
                .with_window_segments(8),
        )
        .with_name("init-roll")
        .with_dvr(dvr_config(&tmp, None));
        route.publish_new_program(SPTS_PROGRAM_ID);
        route.set_init(SPTS_PROGRAM_ID, vec![0xAA; 4]);
        route
            .add_segment(SPTS_PROGRAM_ID, seg(1, Duration::from_secs(1)))
            .unwrap();
        let serving = route.serving(SPTS_PROGRAM_ID).expect("program published");
        serving.poll_dvr().await;
        assert_eq!(archived_periods(&tmp), 1);

        route.set_init(SPTS_PROGRAM_ID, vec![0xBB; 4]);
        let latest = serving.trunk.last_closed_segment();
        let new_init = [0xBB_u8; 4];
        assert!(
            serving
                .dvr
                .lock()
                .as_ref()
                .expect("recorder")
                .needs_poll(serving.dvr_now(), latest),
            "an unarchived init alone asks for a poll"
        );
        serving.poll_dvr().await;
        assert!(
            !serving
                .dvr
                .lock()
                .as_ref()
                .expect("recorder")
                .needs_poll(serving.dvr_now(), latest),
            "the poll handed the new init to the recorder"
        );
        route
            .add_segment(SPTS_PROGRAM_ID, seg(2, Duration::from_secs(1)))
            .unwrap();
        serving.poll_dvr().await;
        assert_eq!(archived_periods(&tmp), 2, "the new init rolled the period");
        let dir = tmp.join("init-roll");
        assert!(
            std::fs::read(dir.join("p0.m4s"))
                .unwrap()
                .starts_with(&[0xAA; 4])
        );
        assert!(
            std::fs::read(dir.join("p1.m4s"))
                .unwrap()
                .starts_with(&new_init)
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    fn dvr_config(root: &std::path::Path, service_id: Option<u16>) -> crate::dvr::DvrConfig {
        crate::dvr::DvrConfig {
            enabled: true,
            archive_root: root.to_string_lossy().to_string(),
            retention_periods: 5,
            retention_bytes: 0,
            period_duration_secs: 3600,
            overrun: crate::dvr::ArchiveOverrunSerde::Gap,
            dvb_service_id: service_id,
            ..crate::dvr::DvrConfig::default()
        }
    }

    fn dvr_test_dir(name: &str) -> test_fixtures::process::Scratch {
        test_fixtures::process::scratch_dir(&format!("multimux-dvr-route-{name}"))
    }

    /// An init generation is queued for the archive only while recording AND
    /// only when the bytes actually changed: re-declaring the same init must
    /// not append a generation for every declaration, and a route without DVR
    /// queues none at all.
    #[test]
    fn a_dvr_route_logs_only_changed_init_generations() {
        let tmp = dvr_test_dir("init-log");
        let route = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(Duration::from_secs(1))
                .with_window_segments(8),
        )
        .with_dvr(dvr_config(&tmp, None));
        route.publish_new_program(SPTS_PROGRAM_ID);
        route.set_init(SPTS_PROGRAM_ID, vec![0xAA; 4]);
        route.set_init(SPTS_PROGRAM_ID, vec![0xAA; 4]);
        let serving = route.serving(SPTS_PROGRAM_ID).expect("program published");
        assert_eq!(
            serving.init_log_len(),
            1,
            "an identical init must not be queued twice"
        );
        route.set_init(SPTS_PROGRAM_ID, vec![0xBB; 4]);
        assert_eq!(
            serving.init_log_len(),
            2,
            "a changed init is a new generation"
        );

        let plain = RouteHandle::new(RouteConfig::default());
        plain.publish_new_program(SPTS_PROGRAM_ID);
        plain.set_init(SPTS_PROGRAM_ID, vec![0xAA; 4]);
        assert_eq!(
            plain
                .serving(SPTS_PROGRAM_ID)
                .expect("program published")
                .init_log_len(),
            0,
            "a route with DVR off has nothing to archive"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// A poll hands every queued init generation to the recorder, so the log
    /// drains to empty and never grows without bound; with nothing queued the
    /// current init is what the recorder is offered.
    #[tokio::test]
    async fn a_dvr_persist_drains_the_queued_inits_it_handed_over() {
        let tmp = dvr_test_dir("init-drain");
        let route = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(Duration::from_secs(1))
                .with_window_segments(8),
        )
        .with_name("init-drain")
        .with_dvr(dvr_config(&tmp, None));
        route.publish_new_program(SPTS_PROGRAM_ID);
        route.set_init(SPTS_PROGRAM_ID, vec![0xAA; 4]);
        route
            .add_segment(SPTS_PROGRAM_ID, seg(1, Duration::from_secs(1)))
            .expect("add_segment");
        let serving = route.serving(SPTS_PROGRAM_ID).expect("program published");
        assert_eq!(serving.init_log_len(), 1);
        serving.poll_dvr().await;
        assert_eq!(archived_periods(&tmp), 1);
        assert_eq!(serving.init_log_len(), 0);

        route.set_init(SPTS_PROGRAM_ID, vec![0xBB; 4]);
        assert_eq!(serving.init_log_len(), 1);
        serving.poll_dvr().await;
        assert_eq!(
            serving.init_log_len(),
            0,
            "the handed-over generation is drained"
        );
        assert_eq!(
            serving
                .dvr_feed
                .as_ref()
                .and_then(dvr_runtime::RecorderFeed::current_init),
            Some(Bytes::from(vec![0xBB; 4])),
            "with nothing queued the current init is offered"
        );
        route
            .add_segment(SPTS_PROGRAM_ID, seg(2, Duration::from_secs(1)))
            .expect("add_segment");
        serving.poll_dvr().await;
        let scan = crate::testutil::scan_archive(&tmp, "init-drain", Container::Fmp4);
        let periods: Vec<(u32, u32)> = scan
            .segments
            .iter()
            .map(|s| (s.seq.value(), s.period.value()))
            .collect();
        assert_eq!(
            periods,
            [(1, 0), (2, 1)],
            "segment 2 is archived under the new init"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// A poll with nothing new must return before the persist step: an
    /// unnecessary poll would re-enter the recorder on every ingest tick.
    /// The injected panic is the observation — reaching it abandons the
    /// recorder, so a recorder still present proves the persist never ran.
    #[tokio::test]
    async fn a_dvr_poll_with_nothing_new_does_not_touch_the_recorder() {
        let tmp = dvr_test_dir("idle-poll");
        let route = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(Duration::from_secs(1))
                .with_window_segments(8),
        )
        .with_name("idle-poll")
        .with_dvr(dvr_config(&tmp, None));
        route.publish_new_program(SPTS_PROGRAM_ID);
        route.set_init(SPTS_PROGRAM_ID, vec![0xAA; 4]);
        route
            .add_segment(SPTS_PROGRAM_ID, seg(1, Duration::from_secs(1)))
            .expect("add_segment");
        let serving = route.serving(SPTS_PROGRAM_ID).expect("program published");
        serving.poll_dvr().await;
        assert!(serving.dvr.lock().is_some());

        serving.panic_on_persist.store(true, Ordering::SeqCst);
        serving.poll_dvr().await;
        assert!(
            serving.dvr.lock().is_some(),
            "a poll with nothing new reached the persist step"
        );
        assert!(
            serving.panic_on_persist.load(Ordering::SeqCst),
            "the injected panic never ran, so the recorder was not re-entered"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// The audio renditions each own an `HlsOrigin`; writing an audio init
    /// through the route must land on that origin, or a viewer switching to
    /// the rendition has no map segment to start from.
    #[test]
    fn an_audio_rendition_init_is_recorded_on_its_own_origin() {
        let route = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(Duration::from_secs(4))
                .with_window_segments(8)
                .with_audio_renditions(vec![hls_runtime::server::AudioRenditionDecl {
                    group_id: "aac".into(),
                    name: "English".into(),
                    language: "en".into(),
                    default: true,
                    autoselect: true,
                    channels: Some("2".into()),
                    uri: "audio/en.m3u8".into(),
                    characteristics: Vec::new(),
                }])
                .with_audio_rendition_sources(vec![
                    transmux::audio_profile::AudioTrackSelector::Index(0),
                ]),
        );
        route.publish_new_program(SPTS_PROGRAM_ID);
        route.set_audio_init(SPTS_PROGRAM_ID, 0, vec![0xAB; 6]);
        let serving = route.serving(SPTS_PROGRAM_ID).expect("program published");
        assert_eq!(
            serving.audio_servings()[0].origin.init_bytes(),
            Some(Bytes::from(vec![0xAB; 6]))
        );
    }

    fn subtitle_decl(name: &str, uri: &str) -> hls_runtime::server::SubtitleRenditionDecl {
        hls_runtime::server::SubtitleRenditionDecl::new(name, "en", uri)
    }

    /// A subtitle declaration set that would publish a malformed master is
    /// refused: none at all, more than the cap, or an identity count that does
    /// not match the declarations. A valid set is served, and the route's own
    /// accessor reports every one of them.
    #[test]
    fn subtitle_declarations_are_validated_before_the_master_is_published() {
        let route = Arc::new(RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(Duration::from_secs(4))
                .with_window_segments(8)
                .with_declared_bandwidth_bps(Some(7_000_000u64)),
        ));
        route.publish_new_program(SPTS_PROGRAM_ID);
        let serving = route.serving(SPTS_PROGRAM_ID).expect("program published");
        let master_before = serving
            .ll_hls()
            .master_playlist("media.m3u8")
            .expect("master renders");
        assert!(!master_before.contains("TYPE=SUBTITLES"), "{master_before}");

        assert!(serving.declare_subtitles(&[], &[]).is_none());
        let too_many: Vec<_> = (0..=MAX_SUBTITLE_RENDITIONS)
            .map(|slot| subtitle_decl(&format!("s{slot}"), &format!("subs-{slot}.m3u8")))
            .collect();
        let identities: Vec<String> = (0..=MAX_SUBTITLE_RENDITIONS)
            .map(|slot| format!("page:{slot}"))
            .collect();
        assert!(
            serving.declare_subtitles(&too_many, &identities).is_none(),
            "a set past MAX_SUBTITLE_RENDITIONS must be refused"
        );
        let two = vec![
            subtitle_decl("English", "subs-0.m3u8"),
            subtitle_decl("Deutsch", "subs-1.m3u8"),
        ];
        assert!(
            serving
                .declare_subtitles(&two, &["page:888".to_string()])
                .is_none(),
            "one identity for two declarations must be refused"
        );

        let declared = serving
            .declare_subtitles(&two, &["page:888".to_string(), "page:777".to_string()])
            .expect("a valid set is accepted");
        assert_eq!(declared.len(), 2);
        assert_eq!(route.subtitle_servings(SPTS_PROGRAM_ID).len(), 2);
        let master = serving
            .ll_hls()
            .master_playlist("media.m3u8")
            .expect("master renders");
        assert!(master.contains("TYPE=SUBTITLES"), "{master}");

        // The cap itself is a valid set: exactly MAX_SUBTITLE_RENDITIONS is
        // accepted, only one past it is refused.
        let capped = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(Duration::from_secs(4))
                .with_window_segments(8)
                .with_declared_bandwidth_bps(Some(7_000_000u64)),
        );
        capped.publish_new_program(SPTS_PROGRAM_ID);
        let at_cap: Vec<_> = (0..MAX_SUBTITLE_RENDITIONS)
            .map(|slot| subtitle_decl(&format!("s{slot}"), &format!("subs-{slot}.m3u8")))
            .collect();
        let at_cap_ids: Vec<String> = (0..MAX_SUBTITLE_RENDITIONS)
            .map(|slot| format!("page:{slot}"))
            .collect();
        assert_eq!(
            capped
                .serving(SPTS_PROGRAM_ID)
                .expect("program published")
                .declare_subtitles(&at_cap, &at_cap_ids)
                .map(|servings| servings.len()),
            Some(MAX_SUBTITLE_RENDITIONS)
        );
    }

    /// The subtitle sibling carries `#EXT-X-PROGRAM-DATE-TIME` exactly when the
    /// route asked for arrival-time dates: the sibling origin is built from the
    /// same source setting as the primary, not a fixed one.
    #[tokio::test]
    async fn a_subtitle_playlist_gets_arrival_pdt_only_when_the_route_asks() {
        for (source, expect_pdt) in [
            (crate::config::ProgramDateTimeSource::Arrival, true),
            (crate::config::ProgramDateTimeSource::Off, false),
        ] {
            let route = Arc::new(
                RouteHandle::new(
                    RouteConfig::default()
                        .with_target_duration(Duration::from_secs(4))
                        .with_part_target(Duration::from_millis(500))
                        .with_window_segments(8),
                )
                .with_program_date_time(source),
            );
            route.publish_new_program(SPTS_PROGRAM_ID);
            let serving = route.serving(SPTS_PROGRAM_ID).expect("program published");
            let decls = vec![subtitle_decl("English", "subs-0.m3u8")];
            assert!(
                serving
                    .declare_subtitles(&decls, &["page:888".to_string()])
                    .is_some()
            );
            let subtitle = serving.subtitle_servings()[0].clone();
            subtitle
                .trunk
                .segment_writer()
                .expect("segment writer")
                .publish_segment(media_plane::trunk::SegmentEntry::new(
                    Bytes::from(vec![0xAB; 8]),
                    media_plane::ids::SegmentSeq::new(1),
                    Duration::from_secs(4),
                    stage::Instant::ZERO,
                    false,
                ))
                .expect("publish subtitle segment");

            let app = crate::testutil::app_with(
                &route,
                Arc::new(crate::output::hls::HlsOutput::default()),
            );
            let (status, body) = crate::testutil::get_bytes(&app, "/cam/subs-0.m3u8").await;
            let playlist = String::from_utf8(body).expect("utf-8 playlist");
            assert_eq!(status, axum::http::StatusCode::OK, "{source:?}: {playlist}");
            assert_eq!(
                playlist.contains("#EXT-X-PROGRAM-DATE-TIME:"),
                expect_pdt,
                "{source:?}: {playlist}"
            );
        }
    }

    /// The route feeds the EIT present event of the bytes it ingests to its
    /// DVR recorder: without that, an EIT-aligned period roll never happens.
    /// The genuine capture's present event is pinned in the fixture's
    /// PROVENANCE (TF1, event 0x7857).
    #[tokio::test]
    async fn a_dvr_route_feeds_eit_into_its_recorder() {
        const TF1_SERVICE_ID: u16 = 0x0601;
        let ts_bytes = std::fs::read(test_fixtures::path("ts/tnt-5w-12732v-isi6-10s.ts"))
            .expect("read genuine DVB-T capture");
        let tmp = dvr_test_dir("eit-feed");
        let route = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(Duration::from_secs(1))
                .with_window_segments(8),
        )
        .with_dvr(dvr_config(&tmp, Some(TF1_SERVICE_ID)));
        route.publish_new_program(SPTS_PROGRAM_ID);
        let serving = route.serving(SPTS_PROGRAM_ID).expect("program published");
        serving.poll_dvr().await;
        assert!(
            serving
                .dvr
                .lock()
                .as_ref()
                .expect("recorder")
                .recorder()
                .expect("started")
                .writer()
                .programme()
                .is_none()
        );
        route.feed_si_ts(&ts_bytes);
        serving.poll_dvr().await;
        assert_eq!(
            serving
                .dvr
                .lock()
                .as_ref()
                .expect("recorder")
                .recorder()
                .expect("started")
                .writer()
                .programme()
                .map(|programme| programme.event.event_id),
            Some(0x7857)
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// The genuine capture's following event re-signalled as running in a
    /// version-bumped EIT p/f section, as TS packets: a real programme
    /// transition for `service_id`.
    fn eit_transition_packets(ts_bytes: &[u8], service_id: u16) -> Vec<u8> {
        use broadcast_core::Serialize as WireSerialize;
        use dvb_si::demux::{SiDemux, SiDemuxConfig};
        use dvb_si::tables::eit::{EitKind, EitSection, PID as EIT_PID};
        use dvb_si::tables::{AnyTableSection, RunningStatus, SectionVersion};

        let mut demux = SiDemux::new(
            SiDemuxConfig::for_profile(broadcast_core::Profile::Headend)
                .with_gate_capacity(core::num::NonZeroUsize::MAX)
                .with_dvb_si_pids(false)
                .with_pid(EIT_PID),
        );
        let mut sections = Vec::new();
        for packet in ts_bytes.chunks_exact(mpeg_ts::ts::TS_PACKET_SIZE) {
            for event in demux.feed(packet) {
                if let Ok(AnyTableSection::EitSection(section)) = event.table_section()
                    && section.kind == EitKind::PresentFollowingActual
                    && section.service_id == service_id
                {
                    sections.push(event.bytes().clone());
                }
            }
        }
        let parsed: Vec<EitSection<'_>> = sections
            .iter()
            .map(|b| <EitSection as broadcast_core::Parse>::parse(b).expect("parse"))
            .collect();
        let genuine = &parsed[0];
        let mut following = parsed
            .iter()
            .flat_map(|s| s.events.iter())
            .find(|e| e.running_status != RunningStatus::Running)
            .cloned()
            .expect("a following event");
        following.running_status = RunningStatus::Running;
        let transitioned = EitSection::new(
            genuine.kind,
            genuine.table_id,
            genuine.service_id,
            SectionVersion::new((genuine.version_number + 1) % 32, true, 0, 0),
            genuine.transport_stream_id,
            genuine.original_network_id,
            0,
            genuine.table_id,
            vec![following],
        );
        let mut section = vec![0u8; WireSerialize::serialized_len(&transitioned)];
        WireSerialize::serialize_into(&transitioned, &mut section).expect("serialize");
        mpeg_ts::mux::SectionPacketiser::new(EIT_PID)
            .packetise(&[&section])
            .iter()
            .flat_map(|p| p.iter().copied())
            .collect()
    }

    /// A programme transition the recorder cannot act on (its period roll
    /// fails because the archive directory became unusable) is counted in
    /// `multimux_dvr_si_errors_total`, once per failed attempt.
    #[tokio::test]
    async fn a_failing_eit_transition_is_counted() {
        const TF1_SERVICE_ID: u16 = 0x0601;
        let ts_bytes = std::fs::read(test_fixtures::path("ts/tnt-5w-12732v-isi6-10s.ts"))
            .expect("read genuine DVB-T capture");
        let tmp = dvr_test_dir("si-errors");
        let route = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(Duration::from_secs(1))
                .with_window_segments(8),
        )
        .with_name("sierr")
        .with_dvr(dvr_config(&tmp, Some(TF1_SERVICE_ID)));
        route.publish_new_program(SPTS_PROGRAM_ID);
        route.set_init(SPTS_PROGRAM_ID, vec![0xAA; 4]);
        route.feed_si_ts(&ts_bytes);
        route
            .add_segment(SPTS_PROGRAM_ID, seg(1, Duration::from_secs(1)))
            .expect("add_segment");
        let serving = route.serving(SPTS_PROGRAM_ID).expect("program published");
        serving.poll_dvr().await;
        let archive = tmp.join("sierr");
        assert!(archive.join("p0.m3u8").exists(), "period 0 is open");

        std::fs::remove_dir_all(&archive).expect("remove archive");
        std::fs::write(&archive, b"not a directory").expect("block the archive");
        let before = si_errors_total("sierr");
        route.feed_si_ts(&eit_transition_packets(&ts_bytes, TF1_SERVICE_ID));
        serving.poll_dvr().await;
        assert_eq!(
            si_errors_total("sierr"),
            before + 1.0,
            "the failure is counted"
        );
        serving.poll_dvr().await;
        assert_eq!(
            si_errors_total("sierr"),
            before + 2.0,
            "the retried transition fails, and is counted, again"
        );
        let _ = std::fs::remove_file(&archive);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// An EIT programme transition fed on the ingest path writes nothing: the
    /// period roll (its `#EXT-X-ENDLIST` append and `fsync`) runs in the next
    /// archive poll on the blocking pool. Before, `feed_si_ts` closed the
    /// period on the calling async task, under the route's programs lock.
    #[tokio::test]
    async fn an_eit_transition_on_the_ingest_path_writes_nothing() {
        const TF1_SERVICE_ID: u16 = 0x0601;
        let ts_bytes = std::fs::read(test_fixtures::path("ts/tnt-5w-12732v-isi6-10s.ts"))
            .expect("read genuine DVB-T capture");
        let tmp = dvr_test_dir("eit-no-io");
        let route = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(Duration::from_secs(1))
                .with_window_segments(8),
        )
        .with_name("eitnoio")
        .with_dvr(dvr_config(&tmp, Some(TF1_SERVICE_ID)));
        route.publish_new_program(SPTS_PROGRAM_ID);
        route.set_init(SPTS_PROGRAM_ID, vec![0xAA; 4]);
        route.feed_si_ts(&ts_bytes);
        route
            .add_segment(SPTS_PROGRAM_ID, seg(1, Duration::from_secs(1)))
            .expect("add_segment");
        let serving = route.serving(SPTS_PROGRAM_ID).expect("program published");
        serving.poll_dvr().await;
        let playlist = tmp.join("eitnoio").join("p0.m3u8");
        let before = std::fs::read(&playlist).expect("period 0 is open");

        route.feed_si_ts(&eit_transition_packets(&ts_bytes, TF1_SERVICE_ID));
        assert_eq!(
            std::fs::read(&playlist).expect("p0"),
            before,
            "the ingest path wrote to the archive"
        );
        serving.poll_dvr().await;
        let after = std::fs::read_to_string(&playlist).expect("p0");
        assert!(
            after.ends_with("#EXT-X-ENDLIST\n"),
            "the poll rolls the period: {after}"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// EIT bytes that arrive while an archive poll holds the recorder are
    /// kept and acted on by the next poll. Before, `feed_si` returned early
    /// when it could not take the recorder's lock and the section was lost.
    #[tokio::test]
    async fn eit_fed_while_a_poll_holds_the_recorder_is_kept() {
        const TF1_SERVICE_ID: u16 = 0x0601;
        let ts_bytes = std::fs::read(test_fixtures::path("ts/tnt-5w-12732v-isi6-10s.ts"))
            .expect("read genuine DVB-T capture");
        let tmp = dvr_test_dir("eit-held");
        let route = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(Duration::from_secs(1))
                .with_window_segments(8),
        )
        .with_name("eitheld")
        .with_dvr(dvr_config(&tmp, Some(TF1_SERVICE_ID)));
        route.publish_new_program(SPTS_PROGRAM_ID);
        let serving = route.serving(SPTS_PROGRAM_ID).expect("program published");
        serving.poll_dvr().await;
        {
            let _held_by_a_poll = serving.dvr.lock();
            route.feed_si_ts(&ts_bytes);
        }
        serving.poll_dvr().await;
        assert_eq!(
            serving
                .dvr
                .lock()
                .as_ref()
                .expect("recorder")
                .recorder()
                .expect("started")
                .writer()
                .programme()
                .map(|programme| programme.event.event_id),
            Some(0x7857),
            "the EIT fed during the poll reached the recorder"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// A recorder that starts after segments have closed dates them by when
    /// they closed: the newest closed segment ends at the poll, the older ones
    /// before it. Before, the first segment the recorder saw was taken to have
    /// ended at the poll, so every backlog segment was dated late, the newest
    /// in the future.
    #[tokio::test]
    async fn a_late_recorder_dates_its_backlog_by_when_it_closed() {
        let tmp = dvr_test_dir("late-pdt");
        let route = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(Duration::from_secs(1))
                .with_window_segments(8),
        )
        .with_name("latepdt")
        .with_dvr(dvr_config(&tmp, None));
        route.publish_new_program(SPTS_PROGRAM_ID);
        route.set_init(SPTS_PROGRAM_ID, vec![0xAA; 4]);
        for n in 1..=3 {
            route
                .add_segment(SPTS_PROGRAM_ID, seg(n, Duration::from_secs(1)))
                .expect("add_segment");
        }
        let serving = route.serving(SPTS_PROGRAM_ID).expect("program published");
        serving.poll_dvr().await;
        let polled = jiff::Timestamp::now();
        let scan = crate::testutil::scan_archive(&tmp, "latepdt", Container::Fmp4);
        let ends: Vec<jiff::Timestamp> = scan
            .segments
            .iter()
            .map(|s| {
                s.wall.expect("dated")
                    + jiff::SignedDuration::try_from(s.duration).expect("duration")
            })
            .collect();
        assert_eq!(ends.len(), 3);
        assert!(
            ends.iter().all(|end| *end <= polled),
            "a backlog segment is dated after the poll that archived it: {ends:?} > {polled}"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    fn si_errors_total(route_label: &str) -> f64 {
        crate::prometheus::install()
            .render()
            .lines()
            .filter(|l| l.starts_with("multimux_dvr_si_errors_total{"))
            .filter(|l| l.contains(&format!("route=\"{route_label}\"")))
            .filter_map(|l| l.rsplit(' ').next()?.parse::<f64>().ok())
            .sum()
    }

    fn counter_total(metric: &str, route_label: &str) -> f64 {
        crate::prometheus::install()
            .render()
            .lines()
            .filter(|l| l.starts_with(&format!("{metric}{{")))
            .filter(|l| l.contains(&format!("route=\"{route_label}\"")))
            .filter_map(|l| l.rsplit(' ').next()?.parse::<f64>().ok())
            .sum()
    }

    fn archived_seqs(root: &std::path::Path, name: &str) -> Vec<u32> {
        let scan = crate::testutil::scan_archive(root, name, Container::Fmp4);
        assert!(scan.conflicts.is_empty(), "{:?}", scan.conflicts);
        scan.segments.iter().map(|s| s.seq.value()).collect()
    }

    async fn replaced_route_records(with_dash_requests: bool) {
        let tmp = dvr_test_dir(if with_dash_requests {
            "replace-dash"
        } else {
            "replace"
        });
        let config = || {
            RouteConfig::default()
                .with_target_duration(Duration::from_secs(1))
                .with_window_segments(8)
        };
        let old = RouteHandle::new(config())
            .with_name("replaced")
            .with_dvr(dvr_config(&tmp, None));
        old.publish_new_program(SPTS_PROGRAM_ID);
        old.set_init(SPTS_PROGRAM_ID, vec![0xAA; 4]);
        old.add_segment(SPTS_PROGRAM_ID, seg(1, Duration::from_secs(1)))
            .expect("add_segment");
        old.drain_dvr().await;
        assert_eq!(archived_seqs(&tmp, "replaced"), [1]);

        let new = RouteHandle::new(config())
            .with_name("replaced")
            .with_dvr(dvr_config(&tmp, None));
        new.continue_from(&old);
        drop(old);
        new.publish_new_program(SPTS_PROGRAM_ID);
        new.set_init(SPTS_PROGRAM_ID, vec![0xAA; 4]);
        let serving = new.serving(SPTS_PROGRAM_ID).expect("program published");
        for n in 1..=4 {
            new.add_segment(SPTS_PROGRAM_ID, seg(n, Duration::from_secs(1)))
                .expect("add_segment");
            if with_dash_requests {
                let _ = serving.dash_window_segments();
            }
            serving.poll_dvr().await;
        }
        new.drain_dvr().await;
        let seqs = archived_seqs(&tmp, "replaced");
        assert_eq!(
            seqs.len(),
            5,
            "the replacement recorded every segment: {seqs:?}"
        );
        assert!(seqs[0] < seqs[1], "{seqs:?}");
        assert!(
            seqs[1..].windows(2).all(|w| w[1] == w[0] + 1),
            "the replacement's four segments are contiguous: {seqs:?}"
        );
        assert!(
            serving.dvr.lock().is_some(),
            "the replacement holds the recorder"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// A replaced route's successor records from its first segment: the old
    /// route's program is still retained (for the DASH window) and used to
    /// keep its recorder, and with it the archive directory's lock, so the
    /// successor stayed `Locked` forever.
    #[tokio::test]
    async fn a_replaced_route_records_every_segment() {
        replaced_route_records(false).await;
    }

    /// As above, with DASH window requests between the segments.
    #[tokio::test]
    async fn a_replaced_route_with_dash_requests_records_every_segment() {
        replaced_route_records(true).await;
    }

    const SERVICE_A: u16 = 0x0601;
    const SERVICE_B: u16 = 0x0602;
    const SERVICE_C: u16 = 0x0603;

    fn program_seg(seq: u32, byte: u8) -> transmux::ll_hls::SegmentInfo {
        transmux::ll_hls::SegmentInfo::new(vec![byte; 8], Duration::from_secs(1), seq)
            .with_part_count(1)
    }

    fn archived_bytes(root: &std::path::Path, name: &str) -> Vec<(u32, u8)> {
        let archive = dvr_runtime::fs::FsArchive::open(
            root,
            &crate::dvr::archive_name(name).expect("archive name"),
            dvr_runtime::ArchiveContainer::Fmp4,
            crate::dvr::DvrConfig::default().cache_limits(),
        );
        let scan = archive.scan().expect("scan");
        assert!(scan.conflicts.is_empty(), "{name}: {:?}", scan.conflicts);
        scan.segments
            .iter()
            .map(|s| {
                let bytes = archive.read(s).expect("read");
                assert!(bytes.iter().all(|b| *b == bytes[0]), "{name}: mixed bytes");
                (s.seq.value(), bytes[0])
            })
            .collect()
    }

    fn archive_dirs(root: &std::path::Path) -> Vec<String> {
        let mut dirs: Vec<String> = std::fs::read_dir(root)
            .expect("archive root")
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .collect();
        dirs.sort();
        dirs
    }

    fn mpts_route(root: &std::path::Path, name: &str, service: Option<u16>) -> RouteHandle {
        RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(Duration::from_secs(1))
                .with_window_segments(8),
        )
        .with_name(name)
        .with_dvr(dvr_config(root, service))
    }

    fn publish_services(route: &RouteHandle, services: &[u16]) {
        for (ordinal, service) in services.iter().enumerate() {
            let program = ProgramId::new(u32::try_from(ordinal).expect("ordinal"));
            route.publish_new_service(program, *service);
            route.set_init(program, vec![0xAA; 4]);
        }
    }

    fn add_service_segment(route: &RouteHandle, services: &[u16], service: u16, seq: u32) {
        let ordinal = services
            .iter()
            .position(|s| *s == service)
            .expect("service");
        let program = ProgramId::new(u32::try_from(ordinal).expect("ordinal"));
        let byte = u8::try_from(service & 0xFF).expect("byte");
        route
            .add_segment(program, program_seg(seq, byte))
            .expect("add_segment");
    }

    /// #3950: three services (`program_number` 0x0601/0x0602/0x0603, program
    /// ids 0, 1, 2) record into `r/`, `r@1538` and `r@1539`, named by
    /// `program_number`, not by the program's position in the stream.
    #[tokio::test]
    async fn each_service_records_into_its_program_number_archive() {
        let tmp = dvr_test_dir("mpts-own");
        let route = mpts_route(&tmp, "r", Some(SERVICE_A));
        let services = [SERVICE_A, SERVICE_B, SERVICE_C];
        publish_services(&route, &services);
        for service in services {
            for seq in 1..=2 {
                add_service_segment(&route, &services, service, seq);
            }
        }
        route.drain_dvr().await;
        assert_eq!(archive_dirs(&tmp), ["r", "r@1538", "r@1539"]);
        assert_eq!(archived_bytes(&tmp, "r"), [(1, 0x01), (2, 0x01)]);
        assert_eq!(archived_bytes(&tmp, "r@1538"), [(1, 0x02), (2, 0x02)]);
        assert_eq!(archived_bytes(&tmp, "r@1539"), [(1, 0x03), (2, 0x03)]);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// A source with three programmes, one of which starts late and one of
    /// which disappears and returns with other tracks: each programme's
    /// archive plays back the samples its programme sent, in sequence order,
    /// and the returning programme's archive carries the init bytes it
    /// returned with.
    #[tokio::test]
    async fn three_programmes_one_late_one_returning_with_other_tracks_play_back_as_recorded() {
        let tmp = dvr_test_dir("mpts-three");
        let route = mpts_route(&tmp, "tri", Some(SERVICE_A));
        let services = [SERVICE_A, SERVICE_B, SERVICE_C];
        let program = |service: u16| {
            ProgramId::new(
                u32::try_from(
                    services
                        .iter()
                        .position(|s| *s == service)
                        .expect("service"),
                )
                .expect("ordinal"),
            )
        };
        // A and C start; B starts late.
        route.publish_new_service(program(SERVICE_A), SERVICE_A);
        route.set_init(program(SERVICE_A), vec![0xA0; 4]);
        route.publish_new_service(program(SERVICE_C), SERVICE_C);
        route.set_init(program(SERVICE_C), vec![0xC0; 4]);
        for seq in 1..=2 {
            add_service_segment(&route, &services, SERVICE_A, seq);
            add_service_segment(&route, &services, SERVICE_C, seq);
        }
        route.drain_dvr().await;

        // B appears, at sequence 3.
        route.publish_new_service(program(SERVICE_B), SERVICE_B);
        route.set_init(program(SERVICE_B), vec![0xB0; 4]);
        for seq in 3..=4 {
            add_service_segment(&route, &services, SERVICE_A, seq);
            add_service_segment(&route, &services, SERVICE_B, seq);
            add_service_segment(&route, &services, SERVICE_C, seq);
        }
        route.drain_dvr().await;

        // C disappears while A and B go on.
        for seq in 5..=6 {
            add_service_segment(&route, &services, SERVICE_A, seq);
            add_service_segment(&route, &services, SERVICE_B, seq);
        }
        route.drain_dvr().await;

        // C returns with other tracks: a new init, new track specs, numbered
        // on from 7.
        route.set_init(program(SERVICE_C), vec![0xC1; 4]);
        route.set_track_specs(program(SERVICE_C), vec![video_spec(TrackId::new(2))]);
        for seq in 7..=8 {
            add_service_segment(&route, &services, SERVICE_A, seq);
            add_service_segment(&route, &services, SERVICE_B, seq);
            add_service_segment(&route, &services, SERVICE_C, seq);
        }
        route.drain_dvr().await;

        // Play each archive back: every segment the archive lists reads its
        // programme's bytes, in the order that programme sent them.
        let played = |name: &str| -> (Vec<(u32, u8)>, Option<Bytes>, Option<Bytes>) {
            let archive = dvr_runtime::fs::FsArchive::open(
                &tmp,
                &crate::dvr::archive_name(name).expect("archive name"),
                dvr_runtime::ArchiveContainer::Fmp4,
                crate::dvr::DvrConfig::default().cache_limits(),
            );
            let scan = archive.scan().expect("scan");
            assert!(scan.conflicts.is_empty(), "{name}: {:?}", scan.conflicts);
            let first_init = archive
                .period_init(dvr_runtime::PeriodNum::new(0))
                .expect("first init");
            let last = scan
                .segments
                .iter()
                .map(|s| s.period)
                .max()
                .expect("a period");
            let last_init = archive.period_init(last).expect("last init");
            let bytes = scan
                .segments
                .iter()
                .map(|s| {
                    let data = archive.read(s).expect("read");
                    assert!(data.iter().all(|b| *b == data[0]), "{name}: mixed bytes");
                    (s.seq.value(), data[0])
                })
                .collect();
            (bytes, first_init, last_init)
        };
        let (a, _, _) = played("tri");
        let (b, _, _) = played("tri@1538");
        let (c, c_first, c_last) = played("tri@1539");
        assert_eq!(
            a,
            [
                (1, 0x01),
                (2, 0x01),
                (3, 0x01),
                (4, 0x01),
                (5, 0x01),
                (6, 0x01),
                (7, 0x01),
                (8, 0x01)
            ],
            "A's archive holds its own samples"
        );
        assert_eq!(
            b,
            [
                (3, 0x02),
                (4, 0x02),
                (5, 0x02),
                (6, 0x02),
                (7, 0x02),
                (8, 0x02)
            ],
            "B's archive starts at the sample B first sent"
        );
        assert_eq!(
            c,
            [
                (1, 0x03),
                (2, 0x03),
                (3, 0x03),
                (4, 0x03),
                (7, 0x03),
                (8, 0x03)
            ],
            "C's archive skips the sequences C was away for and resumes at its return"
        );
        assert_eq!(c_first, Some(Bytes::from_static(&[0xC0; 4])));
        assert_eq!(
            c_last,
            Some(Bytes::from_static(&[0xC1; 4])),
            "the returning programme's archive carries the init it returned with"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// #3950: with `dvb_service_id` set, the default program tracks it and
    /// every other program tracks its own service's EIT present event: TF1,
    /// LCP and LCI of a genuine DVB-T capture, program ids 0, 1 and 2.
    #[tokio::test]
    async fn each_service_tracks_its_own_eit() {
        let ts_bytes = std::fs::read(test_fixtures::path("ts/tnt-5w-12732v-isi6-10s.ts"))
            .expect("read genuine DVB-T capture");
        let tmp = dvr_test_dir("mpts-eit");
        const LCP: u16 = 0x0609;
        const LCI: u16 = 0x060A;
        let route = mpts_route(&tmp, "re", Some(SERVICE_A));
        let services = [SERVICE_A, LCP, LCI];
        publish_services(&route, &services);
        route.drain_dvr().await;
        route.feed_si_ts(&ts_bytes);
        route.drain_dvr().await;
        let titles: Vec<(u16, Option<String>)> = (0..3)
            .map(|ordinal| {
                let serving = route.serving(ProgramId::new(ordinal)).expect("published");
                let guard = serving.dvr.lock();
                let programme = guard
                    .as_ref()
                    .expect("recorder")
                    .recorder()
                    .expect("started")
                    .writer()
                    .programme();
                (
                    programme.map_or(0, |p| p.service_id),
                    programme.and_then(|p| p.event.event_name.clone()),
                )
            })
            .collect();
        assert_eq!(
            titles,
            [
                (
                    SERVICE_A,
                    Some("50' inside. \"Le mag\" (55/106)".to_string())
                ),
                (LCP, Some("Questions au gouvernement".to_string())),
                (LCI, Some("22h".to_string())),
            ]
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// #3950: the default archive holds the `dvb_service_id` service only,
    /// whatever its position: a restart where a lower `program_number`
    /// (0x0601) appears ahead of it makes 0x0601 program id 0, yet `pl/`
    /// keeps 0x0602 alone and 0x0601 gets its own `pl@1537`. Before, program
    /// id 0 always recorded into `pl/`, so 0x0601 was appended to 0x0602's
    /// recording.
    #[tokio::test]
    async fn a_restart_with_a_new_lower_program_number_keeps_each_service_in_its_archive() {
        let tmp = dvr_test_dir("mpts-restart");
        let first_run = [SERVICE_B, SERVICE_C];
        {
            let route = mpts_route(&tmp, "pl", Some(SERVICE_B));
            publish_services(&route, &first_run);
            for service in first_run {
                for seq in 1..=2 {
                    add_service_segment(&route, &first_run, service, seq);
                }
            }
            route.drain_dvr().await;
        }
        let floors =
            crate::dvr::read_archives(&dvr_config(&tmp, Some(SERVICE_B)), "pl", Container::Fmp4)
                .await
                .expect("floors")
                .floors;
        let second_run = [SERVICE_A, SERVICE_B, SERVICE_C];
        let route = mpts_route(&tmp, "pl", Some(SERVICE_B)).with_archive_floors(floors);
        publish_services(&route, &second_run);
        for service in second_run {
            add_service_segment(&route, &second_run, service, 1);
        }
        route.drain_dvr().await;
        assert_eq!(
            archived_bytes(&tmp, "pl"),
            [(1, 0x02), (2, 0x02), (3, 0x02)]
        );
        assert_eq!(archived_bytes(&tmp, "pl@1537"), [(1, 0x01)]);
        assert_eq!(
            archived_bytes(&tmp, "pl@1539"),
            [(1, 0x03), (2, 0x03), (3, 0x03)]
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// Both gauges carry the route's name only, so once a route is replaced
    /// they say what the replacement found, whatever the old one still learns.
    #[tokio::test]
    async fn a_replaced_route_no_longer_writes_the_recording_gauges() {
        crate::prometheus::install();
        let tmp = dvr_test_dir("replaced-gauges");
        std::fs::write(tmp.join("rg"), b"not a directory").expect("damage");
        let config = dvr_config(&tmp, None);
        let found = || crate::dvr::read_archives(&config, "rg", Container::Fmp4);
        let gauge = || crate::testutil::rendered_total("multimux_dvr_archive_unreadable", "\"rg\"");
        let old = mpts_route(&tmp, "rg", None).with_archive_start(found().await.expect("start"));
        assert_eq!(gauge(), Some(1.0));
        std::fs::remove_file(tmp.join("rg")).expect("repair");
        let new = mpts_route(&tmp, "rg", None).with_archive_start(found().await.expect("start"));
        new.continue_from(&old);
        assert_eq!(gauge(), Some(0.0));
        old.archive_faults.publish("rg");
        assert_eq!(gauge(), Some(0.0));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// #3950: an SPTS input without `dvb_service_id` stays in `<route>/`
    /// across a restart: its archive alone gives no reason to split.
    #[tokio::test]
    async fn an_spts_without_a_service_id_stays_in_the_default_archive() {
        let tmp = dvr_test_dir("spts-stays");
        for run in 0..2u32 {
            let floors = crate::dvr::read_archives(&dvr_config(&tmp, None), "rs", Container::Fmp4)
                .await
                .expect("floors")
                .floors;
            let route = mpts_route(&tmp, "rs", None).with_archive_floors(floors);
            publish_services(&route, &[SERVICE_A]);
            add_service_segment(&route, &[SERVICE_A], SERVICE_A, 1);
            // The previous run's just-released lock can be held a moment
            // longer by a process another test spawns (see
            // `RecorderSlot::take_over`), so the recording is awaited, bounded.
            let expected = usize::try_from(run + 1).expect("count");
            let recorded = async {
                loop {
                    route.drain_dvr().await;
                    if archived_bytes(&tmp, "rs").len() == expected {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            };
            tokio::time::timeout(Duration::from_secs(40), recorded)
                .await
                .expect("the run records");
            assert_eq!(
                archive_dirs(&tmp),
                ["rs"],
                "run {run}: no per-program archive"
            );
        }
        assert_eq!(archived_bytes(&tmp, "rs"), [(1, 0x01), (2, 0x01)]);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// #3950: without `dvb_service_id`, an input that turns out to carry a
    /// second program moves every numbered program to its own archive: the
    /// first service's earlier recording stays in `rt/`, which never holds
    /// the second service.
    #[tokio::test]
    async fn an_spts_turning_mpts_without_a_service_id_moves_every_program() {
        let tmp = dvr_test_dir("spts-mpts");
        let route = mpts_route(&tmp, "rt", None);
        publish_services(&route, &[SERVICE_A]);
        for seq in 1..=2 {
            add_service_segment(&route, &[SERVICE_A], SERVICE_A, seq);
        }
        route.drain_dvr().await;
        let services = [SERVICE_A, SERVICE_B];
        route.publish_new_service(ProgramId::new(1), SERVICE_B);
        route.set_init(ProgramId::new(1), vec![0xAA; 4]);
        for seq in 3..=4 {
            add_service_segment(&route, &services, SERVICE_A, seq);
        }
        add_service_segment(&route, &services, SERVICE_B, 1);
        route.drain_dvr().await;
        add_service_segment(&route, &services, SERVICE_A, 5);
        route.drain_dvr().await;
        assert_eq!(archive_dirs(&tmp), ["rt", "rt@1537", "rt@1538"]);
        let default = archived_bytes(&tmp, "rt");
        assert!(default.iter().all(|(_, b)| *b == 0x01), "{default:?}");
        assert_eq!(&default[..2], [(1, 0x01), (2, 0x01)]);
        assert_eq!(
            archived_bytes(&tmp, "rt@1537"),
            [(3, 0x01), (4, 0x01), (5, 0x01)]
        );
        assert_eq!(archived_bytes(&tmp, "rt@1538"), [(1, 0x02)]);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// #3950: a PMT that resolves mid-stream gives its service the next
    /// program id; it still records into its own `program_number` archive.
    #[tokio::test]
    async fn a_late_pmt_records_into_its_own_program_number_archive() {
        let tmp = dvr_test_dir("mpts-late");
        let route = mpts_route(&tmp, "rl", Some(SERVICE_A));
        let early = [SERVICE_A, SERVICE_C];
        publish_services(&route, &early);
        for service in early {
            add_service_segment(&route, &early, service, 1);
        }
        route.drain_dvr().await;
        route.publish_new_service(ProgramId::new(2), SERVICE_B);
        route.set_init(ProgramId::new(2), vec![0xAA; 4]);
        route
            .add_segment(ProgramId::new(2), program_seg(1, 0x02))
            .expect("add_segment");
        route.drain_dvr().await;
        assert_eq!(archive_dirs(&tmp), ["rl", "rl@1538", "rl@1539"]);
        assert_eq!(archived_bytes(&tmp, "rl@1538"), [(1, 0x02)]);
        assert_eq!(archived_bytes(&tmp, "rl@1539"), [(1, 0x03)]);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// #3950 (probe P3): a replaced SPTS route without `dvb_service_id` whose
    /// successor announces a second program before its first poll moves the
    /// first service to `pm@1538`. The predecessor's recorder (of `pm/`) is
    /// archived and released, never succeeded across archives: before, the
    /// moved program took it over and kept writing `pm/`.
    #[tokio::test]
    async fn a_move_never_takes_over_the_predecessor_of_another_archive() {
        let tmp = dvr_test_dir("move-replace");
        let old = mpts_route(&tmp, "pm", None);
        publish_services(&old, &[SERVICE_B]);
        for seq in 1..=2 {
            add_service_segment(&old, &[SERVICE_B], SERVICE_B, seq);
        }
        old.drain_dvr().await;
        let new = mpts_route(&tmp, "pm", None);
        new.continue_from(&old);
        drop(old);
        let services = [SERVICE_B, SERVICE_C];
        publish_services(&new, &services);
        assert_eq!(
            new.serving(ProgramId::new(0)).expect("published").archive(),
            Some(crate::dvr::ProgramArchive::Program(SERVICE_B))
        );
        for seq in 1..=2 {
            add_service_segment(&new, &services, SERVICE_B, seq);
        }
        new.drain_dvr().await;
        assert_eq!(archived_bytes(&tmp, "pm"), [(1, 0x02), (2, 0x02)]);
        assert_eq!(archived_bytes(&tmp, "pm@1538"), [(4, 0x02), (5, 0x02)]);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// #3950 (probe P6): a program moved before its recorder ever started
    /// records from its first segment: the moved recorder starts from the
    /// unstarted one's cursor. Before, it pinned a new cursor at the move and
    /// segments 1-3 were recorded nowhere.
    #[tokio::test]
    async fn a_move_before_the_first_poll_records_every_segment() {
        let tmp = dvr_test_dir("move-unpolled");
        let route = mpts_route(&tmp, "pc", None);
        publish_services(&route, &[SERVICE_B]);
        for seq in 1..=3 {
            add_service_segment(&route, &[SERVICE_B], SERVICE_B, seq);
        }
        let services = [SERVICE_B, SERVICE_C];
        route.publish_new_service(ProgramId::new(1), SERVICE_C);
        add_service_segment(&route, &services, SERVICE_B, 4);
        route.drain_dvr().await;
        assert_eq!(
            archived_bytes(&tmp, "pc@1538"),
            [(1, 0x02), (2, 0x02), (3, 0x02), (4, 0x02)]
        );
        assert_eq!(archive_dirs(&tmp), ["pc@1538", "pc@1539"]);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// A program moved to its own archive mid-stream archives the segments
    /// closed after the move against the init each was closed under: the
    /// generations the old recorder took from the feed in its final poll are
    /// still the new archive's. Before, the new archive knew only the newest
    /// init, so both segments sat in one period under it.
    #[tokio::test]
    async fn a_move_mid_stream_keeps_the_init_of_each_backlog_segment() {
        let tmp = dvr_test_dir("move-init");
        let route = mpts_route(&tmp, "pi", None);
        publish_services(&route, &[SERVICE_B]);
        for seq in 1..=2 {
            add_service_segment(&route, &[SERVICE_B], SERVICE_B, seq);
        }
        route.drain_dvr().await;
        let services = [SERVICE_B, SERVICE_C];
        route.publish_new_service(ProgramId::new(1), SERVICE_C);
        add_service_segment(&route, &services, SERVICE_B, 3);
        route.set_init(ProgramId::new(0), vec![0xBB; 4]);
        add_service_segment(&route, &services, SERVICE_B, 4);
        route.drain_dvr().await;
        let scan = crate::testutil::scan_archive(&tmp, "pi@1538", Container::Fmp4);
        let periods: Vec<u32> = scan.segments.iter().map(|s| s.period.value()).collect();
        assert_eq!(periods.len(), 2, "{periods:?}");
        assert_ne!(periods[0], periods[1], "{periods:?}");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// #3950 (probe P4): a program whose default-archive recorder waits on a
    /// lock another recorder holds, moved meanwhile, records into its own
    /// archive from its first segment. Before, segment 1 was lost.
    #[tokio::test]
    async fn a_move_while_the_default_archive_is_locked_records_every_segment() {
        let tmp = dvr_test_dir("move-locked");
        let config = dvr_config(&tmp, None)
            .to_archive_config(Container::Fmp4, Duration::from_secs(1), 0)
            .expect("archive config");
        let foreign = dvr_runtime::fs::FsRecorder::new(
            &tmp,
            crate::dvr::archive_name("pf").expect("archive name"),
            config,
            &test_trunk(),
        )
        .expect("the foreign recorder holds pf/");
        let route = mpts_route(&tmp, "pf", None);
        publish_services(&route, &[SERVICE_B]);
        add_service_segment(&route, &[SERVICE_B], SERVICE_B, 1);
        route.drain_dvr().await;
        let services = [SERVICE_B, SERVICE_C];
        route.publish_new_service(ProgramId::new(1), SERVICE_C);
        add_service_segment(&route, &services, SERVICE_B, 2);
        route.drain_dvr().await;
        assert_eq!(archived_bytes(&tmp, "pf@1538"), [(1, 0x02), (2, 0x02)]);
        drop(foreign);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// #3950: a reconnect whose PAT renumbers the program ids (0x0601 now
    /// ahead of the `dvb_service_id` service 0x0602) hands each service's
    /// recorder to the same service: `pr/` stays 0x0602 alone. Before, the
    /// default archive's recorder went to whatever was now program id 0.
    #[tokio::test]
    async fn a_reconnect_that_renumbers_programs_keeps_each_service_in_its_archive() {
        let tmp = dvr_test_dir("mpts-renumber");
        let route = mpts_route(&tmp, "pr", Some(SERVICE_B));
        let before = [SERVICE_B, SERVICE_C];
        publish_services(&route, &before);
        for service in before {
            add_service_segment(&route, &before, service, 1);
        }
        route.drain_dvr().await;
        for ordinal in 0..2 {
            let program = ProgramId::new(ordinal);
            let trunk = Arc::clone(&route.serving(program).expect("published").trunk);
            route.release_program(program, &trunk);
        }
        let after = [SERVICE_A, SERVICE_B, SERVICE_C];
        publish_services(&route, &after);
        for service in after {
            add_service_segment(&route, &after, service, 1);
        }
        route.drain_dvr().await;
        route.drain_dvr().await;
        for (name, byte) in [("pr", 0x02u8), ("pr@1537", 0x01), ("pr@1539", 0x03)] {
            let archived = archived_bytes(&tmp, name);
            assert!(!archived.is_empty(), "{name}");
            assert!(
                archived.iter().all(|(_, b)| *b == byte),
                "{name}: {archived:?}"
            );
        }
        assert_eq!(archived_bytes(&tmp, "pr").len(), 2);
        assert_eq!(archived_bytes(&tmp, "pr@1539").len(), 2);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// #3950: a replaced multi-program route keeps recording every service,
    /// each successor taking over its own archive's lock, with no gap.
    #[tokio::test]
    async fn a_replaced_multi_program_route_records_every_program() {
        let tmp = dvr_test_dir("mpts-replace");
        let services = [SERVICE_A, SERVICE_B];
        let old = mpts_route(&tmp, "rp", Some(SERVICE_A));
        publish_services(&old, &services);
        for service in services {
            add_service_segment(&old, &services, service, 1);
        }
        old.drain_dvr().await;
        for service in services {
            add_service_segment(&old, &services, service, 2);
        }
        let new = mpts_route(&tmp, "rp", Some(SERVICE_A));
        new.continue_from(&old);
        drop(old);
        publish_services(&new, &services);
        for seq in 1..=2 {
            for service in services {
                add_service_segment(&new, &services, service, seq);
            }
            new.drain_dvr().await;
        }
        for name in ["rp", "rp@1538"] {
            let seqs: Vec<u32> = archived_bytes(&tmp, name)
                .into_iter()
                .map(|(seq, _)| seq)
                .collect();
            assert_eq!(seqs, [1, 2, 4, 5], "{name}: every segment, old and new");
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }

    fn archive_is_locked(root: &std::path::Path, name: &str) -> bool {
        let config = dvr_config(root, None)
            .to_archive_config(Container::Fmp4, Duration::from_secs(1), 0)
            .expect("archive config");
        matches!(
            dvr_runtime::fs::FsRecorder::new(
                root,
                crate::dvr::archive_name(name).expect("archive name"),
                config,
                &test_trunk(),
            ),
            Err(dvr_runtime::fs::FsError::Locked { .. })
        )
    }

    /// #3950: a service missing from the successor's announcement after a
    /// replace is archived to its last closed segment and its recorder (and
    /// the archive's lock) released at once, so a second replace cannot drop
    /// it unflushed.
    #[tokio::test]
    async fn a_service_gone_after_a_replace_is_flushed_and_released() {
        let tmp = dvr_test_dir("mpts-gone");
        let services = [SERVICE_A, SERVICE_B];
        let old = mpts_route(&tmp, "rg", Some(SERVICE_A));
        publish_services(&old, &services);
        for service in services {
            add_service_segment(&old, &services, service, 1);
        }
        old.drain_dvr().await;
        add_service_segment(&old, &services, SERVICE_B, 2);
        let new = mpts_route(&tmp, "rg", Some(SERVICE_A));
        new.continue_from(&old);
        drop(old);
        publish_services(&new, &[SERVICE_A]);
        if let Some(retired) = new.settle_archive_predecessors() {
            retired.await.expect("retire");
        }
        // A process another test spawns can briefly inherit a just-released
        // lock descriptor (see `RecorderSlot::take_over`), so the release is
        // awaited, bounded, rather than sampled once.
        let released = async {
            while archive_is_locked(&tmp, "rg@1538") {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(10), released)
            .await
            .expect("the gone service's archive lock is released");
        assert!(archive_is_locked(&tmp, "rg"));
        assert_eq!(archived_bytes(&tmp, "rg@1538"), [(1, 0x02), (2, 0x02)]);
        let third = mpts_route(&tmp, "rg", Some(SERVICE_A))
            .with_archive_floors(new.media_sequence_floors());
        third.continue_from(&new);
        drop(new);
        publish_services(&third, &services);
        add_service_segment(&third, &services, SERVICE_B, 1);
        let archived = async {
            loop {
                third.drain_dvr().await;
                if archived_bytes(&tmp, "rg@1538").len() == 3 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(40), archived)
            .await
            .expect("the returning service records");
        assert_eq!(
            archived_bytes(&tmp, "rg@1538"),
            [(1, 0x02), (2, 0x02), (4, 0x02)],
            "the service returns numbered above what it showed (3, its open segment)"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// #3950: a non-default program without a `program_number` (a non-TS
    /// source) is not recorded.
    #[tokio::test]
    async fn a_non_default_program_without_a_program_number_is_not_recorded() {
        let tmp = dvr_test_dir("mpts-unnumbered");
        let route = mpts_route(&tmp, "ru", None);
        route.publish_new_program(SPTS_PROGRAM_ID);
        route.publish_new_program(ProgramId::new(1));
        let unnumbered = route.serving(ProgramId::new(1)).expect("published");
        assert!(!unnumbered.dvr_recording.load(Ordering::SeqCst));
        assert!(
            route
                .serving(SPTS_PROGRAM_ID)
                .expect("published")
                .dvr_recording
                .load(Ordering::SeqCst)
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// #3950: retention applies to each program archive on its own: the
    /// second service's three periods evict its own oldest, never the
    /// default program's.
    #[tokio::test]
    async fn retention_applies_per_program_archive() {
        let tmp = dvr_test_dir("mpts-retention");
        let route = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(Duration::from_secs(1))
                .with_window_segments(8),
        )
        .with_name("rk")
        .with_dvr(crate::dvr::DvrConfig {
            retention_periods: 1,
            ..dvr_config(&tmp, Some(SERVICE_A))
        });
        let services = [SERVICE_A, SERVICE_B];
        publish_services(&route, &services);
        for (seq, init) in [(1, 0xA0), (2, 0xA1)] {
            route.set_init(SPTS_PROGRAM_ID, vec![init; 4]);
            add_service_segment(&route, &services, SERVICE_A, seq);
            route.drain_dvr().await;
        }
        for (seq, init) in [(1, 0xB0), (2, 0xB1), (3, 0xB2)] {
            route.set_init(ProgramId::new(1), vec![init; 4]);
            add_service_segment(&route, &services, SERVICE_B, seq);
            route.drain_dvr().await;
        }
        let seqs = |name| -> Vec<u32> {
            archived_bytes(&tmp, name)
                .into_iter()
                .map(|(seq, _)| seq)
                .collect()
        };
        assert_eq!(seqs("rk"), [1, 2], "one closed period and the open one");
        assert_eq!(seqs("rk@1538"), [2, 3], "its own oldest period evicted");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// Two reconnects before the middle program's first poll: every program's
    /// segment is archived, in order, with no gap.
    #[tokio::test]
    async fn a_reconnect_before_the_first_poll_records_every_run() {
        let tmp = dvr_test_dir("early-reconnect");
        let route = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(Duration::from_secs(1))
                .with_window_segments(8),
        )
        .with_name("early")
        .with_dvr(dvr_config(&tmp, None));
        let first = route.publish_new_program(SPTS_PROGRAM_ID);
        route.set_init(SPTS_PROGRAM_ID, vec![0xAA; 4]);
        route
            .add_segment(SPTS_PROGRAM_ID, seg(1, Duration::from_secs(1)))
            .expect("add_segment");
        route.drain_dvr().await;
        route.release_program(SPTS_PROGRAM_ID, &first);
        let second = route.publish_new_program(SPTS_PROGRAM_ID);
        route.set_init(SPTS_PROGRAM_ID, vec![0xAA; 4]);
        route
            .add_segment(SPTS_PROGRAM_ID, seg(1, Duration::from_secs(1)))
            .expect("add_segment");
        route.release_program(SPTS_PROGRAM_ID, &second);
        route.publish_new_program(SPTS_PROGRAM_ID);
        route.set_init(SPTS_PROGRAM_ID, vec![0xAA; 4]);
        route
            .add_segment(SPTS_PROGRAM_ID, seg(1, Duration::from_secs(1)))
            .expect("add_segment");
        route.drain_dvr().await;
        let seqs = archived_seqs(&tmp, "early");
        assert_eq!(seqs.len(), 3, "{seqs:?}");
        assert!(seqs.windows(2).all(|w| w[1] > w[0]), "{seqs:?}");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// Building a program touches no file: the recorder is created on the
    /// blocking pool by the first poll, not under the programs lock.
    #[tokio::test]
    async fn publishing_a_program_does_no_archive_io() {
        let tmp = dvr_test_dir("lazy-create");
        let route = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(Duration::from_secs(1))
                .with_window_segments(8),
        )
        .with_name("lazy")
        .with_dvr(dvr_config(&tmp, None));
        route.publish_new_program(SPTS_PROGRAM_ID);
        assert!(
            !tmp.join("lazy").exists(),
            "publish_program created the archive directory"
        );
        route.set_init(SPTS_PROGRAM_ID, vec![0xAA; 4]);
        route
            .add_segment(SPTS_PROGRAM_ID, seg(1, Duration::from_secs(1)))
            .expect("add_segment");
        route.drain_dvr().await;
        assert_eq!(archived_seqs(&tmp, "lazy"), [1]);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// An init change landing between the poll's read of the queued init
    /// generations and its drain is not lost: it is handed over on the next
    /// poll, so the segment closed before it keeps the old init and the
    /// period rolls at the segment the new init names.
    #[tokio::test]
    async fn an_init_queued_during_a_poll_is_handed_over_on_the_next() {
        let tmp = dvr_test_dir("init-race");
        let route = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(Duration::from_secs(1))
                .with_window_segments(8),
        )
        .with_name("race")
        .with_dvr(dvr_config(&tmp, None));
        route.publish_new_program(SPTS_PROGRAM_ID);
        route.set_init(SPTS_PROGRAM_ID, vec![0xAA; 4]);
        let serving = route.serving(SPTS_PROGRAM_ID).expect("program published");
        let weak = Arc::downgrade(&serving);
        *serving.after_init_snapshot.lock() = Some(Box::new(move || {
            if let Some(serving) = weak.upgrade() {
                serving.set_init_from(vec![0xBB; 4], media_plane::ids::SegmentSeq::new(2));
            }
        }));
        serving.poll_dvr().await;
        for n in 1..=2 {
            route
                .add_segment(SPTS_PROGRAM_ID, seg(n, Duration::from_secs(1)))
                .expect("add_segment");
        }
        serving.poll_dvr().await;
        let scan = crate::testutil::scan_archive(&tmp, "race", Container::Fmp4);
        let periods: Vec<(u32, u32)> = scan
            .segments
            .iter()
            .map(|s| (s.seq.value(), s.period.value()))
            .collect();
        assert_eq!(periods, [(1, 0), (2, 1)], "the roll lands on segment 2");
        let dir = tmp.join("race");
        assert!(
            std::fs::read(dir.join("p0.m4s"))
                .unwrap()
                .starts_with(&[0xAA; 4])
        );
        assert!(
            std::fs::read(dir.join("p1.m4s"))
                .unwrap()
                .starts_with(&[0xBB; 4])
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// Segments the live ring evicted before the recorder consumed them are
    /// counted in `multimux_dvr_gap_segments_total`.
    #[tokio::test]
    async fn a_dvr_gap_is_counted() {
        let tmp = dvr_test_dir("gap");
        let route = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(Duration::from_secs(1))
                .with_window_segments(2),
        )
        .with_name("gapped")
        .with_dvr(dvr_config(&tmp, None));
        route.publish_new_program(SPTS_PROGRAM_ID);
        route.set_init(SPTS_PROGRAM_ID, vec![0xAA; 4]);
        let serving = route.serving(SPTS_PROGRAM_ID).expect("program published");
        route
            .add_segment(SPTS_PROGRAM_ID, seg(1, Duration::from_secs(1)))
            .expect("add_segment");
        serving.poll_dvr().await;
        let before = counter_total("multimux_dvr_gap_segments_total", "gapped");
        for n in 2..=40 {
            route
                .add_segment(SPTS_PROGRAM_ID, seg(n, Duration::from_secs(1)))
                .expect("add_segment");
        }
        serving.poll_dvr().await;
        let skipped = counter_total("multimux_dvr_gap_segments_total", "gapped") - before;
        let archived = archived_seqs(&tmp, "gapped").len();
        assert!(skipped > 0.0, "the gap is counted");
        assert_eq!(
            skipped as usize + archived,
            40,
            "every segment is either archived or counted"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// A recorder that cannot take its archive's lock holds no pin: under
    /// `overrun: "stall"` segment publication never waits for it. Once the
    /// lock is free, what the live ring still holds is archived and what it
    /// evicted meanwhile is counted in `multimux_dvr_gap_segments_total`.
    /// Before, the waiting recorder's cursor was pinned at program creation
    /// and publication stalled once the ring filled.
    #[tokio::test]
    async fn a_locked_recorder_never_stalls_publication() {
        let tmp = dvr_test_dir("locked-stall");
        let config = dvr_config(&tmp, None).with_overrun(crate::dvr::ArchiveOverrunSerde::Stall);
        let foreign = dvr_runtime::fs::FsRecorder::new(
            &tmp,
            crate::dvr::archive_name("stalled").expect("name"),
            config
                .to_archive_config(Container::Fmp4, Duration::from_secs(1), 0)
                .expect("config"),
            &test_trunk(),
        )
        .expect("the foreign recorder holds the archive");
        let route = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(Duration::from_secs(1))
                .with_window_segments(2),
        )
        .with_name("stalled")
        .with_dvr(config);
        route.publish_new_program(SPTS_PROGRAM_ID);
        route.set_init(SPTS_PROGRAM_ID, vec![0xAA; 4]);
        let serving = route.serving(SPTS_PROGRAM_ID).expect("program published");
        let before = counter_total("multimux_dvr_gap_segments_total", "stalled");
        const PUBLISHED: u32 = 40;
        for n in 1..=PUBLISHED {
            route
                .add_segment(SPTS_PROGRAM_ID, seg(n, Duration::from_secs(1)))
                .expect("publication is never held by a recorder waiting on a lock");
            serving.poll_dvr().await;
        }
        drop(foreign);
        let recorded = async {
            loop {
                serving.poll_dvr().await;
                if serving
                    .dvr
                    .lock()
                    .as_ref()
                    .is_some_and(dvr_runtime::fs::RecorderSlot::is_started)
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(10), recorded)
            .await
            .expect("the recorder starts once the lock is free");
        let skipped = counter_total("multimux_dvr_gap_segments_total", "stalled") - before;
        let archived = archived_seqs(&tmp, "stalled");
        assert!(!archived.is_empty(), "what the ring kept is archived");
        assert_eq!(
            skipped as usize + archived.len(),
            PUBLISHED as usize,
            "every segment is either archived or counted: {archived:?}"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// A recorder held off by a foreign holder of the archive lock warns and
    /// counts `multimux_dvr_archive_locked_total`, retries on a bounded
    /// backoff rather than on every poll, and once the lock is free records
    /// what closed meanwhile and the EIT programme fed while it waited.
    #[tokio::test]
    async fn a_foreign_lock_holder_is_counted_and_retried_on_a_backoff() {
        const TF1_SERVICE_ID: u16 = 0x0601;
        let ts_bytes = std::fs::read(test_fixtures::path("ts/tnt-5w-12732v-isi6-10s.ts"))
            .expect("read genuine DVB-T capture");
        let tmp = dvr_test_dir("foreign-lock");
        let foreign_trunk = Arc::new(Trunk::new(crate::source::base_trunk_config()));
        let foreign = dvr_runtime::fs::FsRecorder::new(
            &tmp,
            crate::dvr::archive_name("held").expect("name"),
            dvr_config(&tmp, None)
                .to_archive_config(Container::Fmp4, Duration::from_secs(1), 0)
                .expect("config"),
            &foreign_trunk,
        )
        .expect("foreign recorder");
        let route = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(Duration::from_secs(1))
                .with_window_segments(8),
        )
        .with_name("held")
        .with_dvr(dvr_config(&tmp, Some(TF1_SERVICE_ID)));
        route.publish_new_program(SPTS_PROGRAM_ID);
        route.set_init(SPTS_PROGRAM_ID, vec![0xAA; 4]);
        let serving = route.serving(SPTS_PROGRAM_ID).expect("program published");
        let before = counter_total("multimux_dvr_archive_locked_total", "held");
        for n in 1..=5 {
            route
                .add_segment(SPTS_PROGRAM_ID, seg(n, Duration::from_secs(1)))
                .expect("add_segment");
            serving.poll_dvr().await;
        }
        assert_eq!(
            counter_total("multimux_dvr_archive_locked_total", "held") - before,
            1.0,
            "five quick polls make one attempt"
        );
        route.feed_si_ts(&ts_bytes);
        drop(foreign);
        tokio::time::sleep(Duration::from_secs(3)).await;
        route.drain_dvr().await;
        assert_eq!(archived_seqs(&tmp, "held"), [1, 2, 3, 4, 5]);
        assert_eq!(
            serving
                .dvr
                .lock()
                .as_ref()
                .expect("recorder")
                .recorder()
                .expect("started")
                .writer()
                .programme()
                .map(|programme| programme.event.event_id),
            Some(0x7857),
            "the EIT fed while the recorder waited reached it"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    async fn flush_after_failed_polls(name: &str, failures: u32) -> (Vec<u32>, f64) {
        let tmp = dvr_test_dir(name);
        let route = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(Duration::from_secs(1))
                .with_window_segments(8),
        )
        .with_name(name)
        .with_dvr(dvr_config(&tmp, None));
        let first = route.publish_new_program(SPTS_PROGRAM_ID);
        route.set_init(SPTS_PROGRAM_ID, vec![0xAA; 4]);
        route
            .add_segment(SPTS_PROGRAM_ID, seg(1, Duration::from_secs(1)))
            .expect("add_segment");
        route.drain_dvr().await;
        route
            .add_segment(SPTS_PROGRAM_ID, seg(2, Duration::from_secs(1)))
            .expect("add_segment");
        route
            .serving(SPTS_PROGRAM_ID)
            .expect("program published")
            .fail_next_polls
            .store(failures, Ordering::SeqCst);
        route.release_program(SPTS_PROGRAM_ID, &first);
        route.publish_new_program(SPTS_PROGRAM_ID);
        route.set_init(SPTS_PROGRAM_ID, vec![0xAA; 4]);
        route
            .add_segment(SPTS_PROGRAM_ID, seg(1, Duration::from_secs(1)))
            .expect("add_segment");
        let before = counter_total("multimux_dvr_predecessor_flush_failed_total", name);
        route.drain_dvr().await;
        let seqs = archived_seqs(&tmp, name);
        let counted = counter_total("multimux_dvr_predecessor_flush_failed_total", name) - before;
        let _ = std::fs::remove_dir_all(&tmp);
        (seqs, counted)
    }

    /// A predecessor whose final poll fails once is polled again, so its last
    /// segment is still archived.
    #[tokio::test]
    async fn a_failed_predecessor_flush_is_retried_once() {
        let (seqs, counted) = flush_after_failed_polls("flush-retry", 1).await;
        assert_eq!(
            seqs.len(),
            3,
            "the predecessor's segment 2 is archived: {seqs:?}"
        );
        assert_eq!(counted, 0.0);
    }

    /// A predecessor whose final poll fails twice is counted in
    /// `multimux_dvr_predecessor_flush_failed_total`, and the successor still
    /// records.
    #[tokio::test]
    async fn a_predecessor_flush_failing_twice_is_counted() {
        let (seqs, counted) = flush_after_failed_polls("flush-lost", 2).await;
        assert_eq!(
            seqs.len(),
            2,
            "segment 2 is lost, the successor records: {seqs:?}"
        );
        assert_eq!(counted, 1.0);
    }

    /// A -> B -> C, with B's recorder create refused `refusals` times (as if
    /// the archive were locked) from B's own first poll on: returns the
    /// archived sequence numbers and how many flush failures were counted.
    async fn refused_middle_program(name: &str, refusals: u32) -> (Vec<u32>, f64) {
        let tmp = dvr_test_dir(name);
        let route = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(Duration::from_secs(1))
                .with_window_segments(8),
        )
        .with_name(name)
        .with_dvr(dvr_config(&tmp, None));
        let a = route.publish_new_program(SPTS_PROGRAM_ID);
        route.set_init(SPTS_PROGRAM_ID, vec![0xAA; 4]);
        route
            .add_segment(SPTS_PROGRAM_ID, seg(1, Duration::from_secs(1)))
            .expect("add_segment");
        route.drain_dvr().await;
        route.release_program(SPTS_PROGRAM_ID, &a);
        let b = route.publish_new_program(SPTS_PROGRAM_ID);
        route.set_init(SPTS_PROGRAM_ID, vec![0xAA; 4]);
        route
            .serving(SPTS_PROGRAM_ID)
            .expect("program published")
            .refuse_next_starts
            .store(refusals, Ordering::SeqCst);
        route
            .add_segment(SPTS_PROGRAM_ID, seg(1, Duration::from_secs(1)))
            .expect("add_segment");
        route.drain_dvr().await;
        route.release_program(SPTS_PROGRAM_ID, &b);
        route.publish_new_program(SPTS_PROGRAM_ID);
        route.set_init(SPTS_PROGRAM_ID, vec![0xAA; 4]);
        route
            .add_segment(SPTS_PROGRAM_ID, seg(1, Duration::from_secs(1)))
            .expect("add_segment");
        let before = counter_total("multimux_dvr_predecessor_flush_failed_total", name);
        route.drain_dvr().await;
        let seqs = archived_seqs(&tmp, name);
        let counted = counter_total("multimux_dvr_predecessor_flush_failed_total", name) - before;
        let _ = std::fs::remove_dir_all(&tmp);
        (seqs, counted)
    }

    /// A middle program whose create was refused and is still backing off when
    /// the next reconnect replaces it is started anyway by the flush, so its
    /// segment is archived.
    #[tokio::test]
    async fn a_refused_middle_program_is_started_by_the_flush() {
        let (seqs, counted) = refused_middle_program("refused-once", 1).await;
        assert_eq!(
            seqs.len(),
            3,
            "A, B and C each archive their segment: {seqs:?}"
        );
        assert_eq!(counted, 0.0);
    }

    /// A middle program that still cannot start after the flush's retry loses
    /// its segment, and the loss is counted, not silent; the successor still
    /// records.
    #[tokio::test]
    async fn a_middle_program_that_never_starts_is_counted() {
        let (seqs, counted) = refused_middle_program("refused-always", 3).await;
        assert_eq!(
            seqs.len(),
            2,
            "A and C archive, B's segment is lost: {seqs:?}"
        );
        assert_eq!(counted, 1.0);
    }

    /// A reconnect while another thread spawns processes still records both
    /// runs. A process spawn duplicates the descriptor table before closing
    /// the close-on-exec descriptors, so a lock file the predecessor's
    /// recorder had just closed could still be held for a moment and the
    /// successor's fresh create was refused (15 of 300 reconnects here);
    /// the successor now takes the predecessor's lock over instead.
    #[tokio::test]
    async fn reconnects_record_every_run_while_processes_are_spawned() {
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let spawner = {
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || {
                let _alone = crate::testutil::PROCESS_SPAWN_FENCE
                    .write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                while !stop.load(Ordering::SeqCst) {
                    let _ = std::process::Command::new("/usr/bin/true").status();
                }
            })
        };
        let mut missed = Vec::new();
        for i in 0..150 {
            let tmp = dvr_test_dir(&format!("spawn-race-{i}"));
            let route = RouteHandle::new(
                RouteConfig::default()
                    .with_target_duration(Duration::from_secs(1))
                    .with_window_segments(8),
            )
            .with_name("spawn-race")
            .with_dvr(dvr_config(&tmp, None));
            let first = route.publish_new_program(SPTS_PROGRAM_ID);
            route.set_init(SPTS_PROGRAM_ID, vec![0xAA; 4]);
            route
                .add_segment(SPTS_PROGRAM_ID, seg(1, Duration::from_secs(1)))
                .expect("add_segment");
            route.drain_dvr().await;
            route.release_program(SPTS_PROGRAM_ID, &first);
            route.publish_new_program(SPTS_PROGRAM_ID);
            route.set_init(SPTS_PROGRAM_ID, vec![0xAA; 4]);
            route
                .add_segment(SPTS_PROGRAM_ID, seg(1, Duration::from_secs(1)))
                .expect("add_segment");
            route.drain_dvr().await;
            let archived = archived_seqs(&tmp, "spawn-race").len();
            if archived != 2 {
                missed.push((i, archived));
            }
            let _ = std::fs::remove_dir_all(&tmp);
        }
        stop.store(true, Ordering::SeqCst);
        spawner.join().expect("spawner");
        assert!(missed.is_empty(), "reconnects that lost a run: {missed:?}");
    }

    const RETAINED_WINDOW: usize = 4;

    fn reconnecting_route() -> RouteHandle {
        RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(Duration::from_secs(4))
                .with_part_target(Duration::from_millis(500))
                .with_window_segments(RETAINED_WINDOW),
        )
    }

    /// One session of `segments` segments that then ends.
    fn session(route: &RouteHandle, segments: u32) -> std::sync::Weak<Trunk> {
        let trunk = route.publish_new_program(SPTS_PROGRAM_ID);
        route.set_init(SPTS_PROGRAM_ID, vec![0xA1; 4]);
        route.set_track_specs(SPTS_PROGRAM_ID, vec![video_spec(TrackId::new(1))]);
        for seq in 1..=segments {
            route
                .add_segment(SPTS_PROGRAM_ID, seg(seq, Duration::from_secs(4)))
                .expect("add_segment");
        }
        route.release_program(SPTS_PROGRAM_ID, &trunk);
        Arc::downgrade(&trunk)
    }

    fn live(trunks: &[std::sync::Weak<Trunk>]) -> usize {
        trunks.iter().filter(|t| t.strong_count() > 0).count()
    }

    /// One full window plus one segment of [`reconnecting_route`].
    const RETENTION: Duration = Duration::from_secs(20);

    /// #5246: a replaced session is served right after the swap and until its time is up, then
    /// freed and no longer listed, though its successor never publishes and nobody asks.
    #[tokio::test(start_paused = true)]
    async fn a_silent_successor_does_not_keep_the_replaced_session() {
        let route = Arc::new(reconnecting_route());
        let app = crate::testutil::app_with(&route, Arc::new(crate::output::dash::DashOutput));
        let old = session(&route, 2);
        let _silent = session(&route, 0);
        let segment = "/cam/seg-1-2.m4s";
        let ok = axum::http::StatusCode::OK;

        tokio::time::sleep(RETENTION - Duration::from_millis(100)).await;
        assert_eq!(crate::testutil::get_bytes(&app, segment).await.0, ok);
        let (status, mpd) = crate::testutil::get_bytes(&app, "/cam/manifest.mpd").await;
        assert_eq!(status, ok);
        assert_eq!(String::from_utf8_lossy(&mpd).matches("<Period").count(), 1);

        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(old.strong_count(), 0, "the replaced session is freed");
        assert_eq!(
            crate::testutil::get_bytes(&app, segment).await.0,
            axum::http::StatusCode::NOT_FOUND
        );
        assert_eq!(
            crate::testutil::get_bytes(&app, "/cam/manifest.mpd")
                .await
                .0,
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            "nothing that is no longer served stays listed"
        );
    }

    /// #5246: every segment the window lists is served by the session that cut it, over many
    /// swaps, and the sessions that cut none of them are gone.
    #[tokio::test]
    async fn every_listed_segment_is_served_across_many_swaps() {
        let route = Arc::new(reconnecting_route());
        let app = crate::testutil::app_with(&route, Arc::new(crate::output::dash::DashOutput));
        let mut trunks = Vec::new();
        for _ in 0..50 {
            trunks.push(session(&route, 1));
            let serving = route.serving(SPTS_PROGRAM_ID).expect("published");
            let window = serving.dash_window_segments();
            assert_eq!(window.len(), trunks.len().min(RETAINED_WINDOW));
            for segment in &window {
                let path = format!("/cam/seg-1-{}.m4s", segment.place.number);
                let (status, _) = crate::testutil::get_bytes(&app, &path).await;
                assert_eq!(status, axum::http::StatusCode::OK, "{path}");
            }
            assert_eq!(live(&trunks), window.len());
            let evicted = window[0].place.number.checked_sub(2);
            if let Some(evicted) = evicted.filter(|n| *n > 0) {
                let (status, _) =
                    crate::testutil::get_bytes(&app, &format!("/cam/seg-1-{evicted}.m4s")).await;
                assert_eq!(status, axum::http::StatusCode::NOT_FOUND);
            }
        }
    }

    /// #5246: a request in flight on a program that is replaced under it still finds the older
    /// session its window lists, without keeping that session alive itself.
    #[test]
    fn a_request_on_a_replaced_program_finds_what_its_successor_retains() {
        let route = reconnecting_route();
        let first = session(&route, 1);
        let _second = session(&route, 1);
        let in_flight = route.serving(SPTS_PROGRAM_ID).expect("published");
        let _third = session(&route, 1);
        assert_eq!(in_flight.retained_servings().len(), 1);
        assert_eq!(in_flight.dash_window_segments().len(), 2);
        session(&route, RETAINED_WINDOW as u32);
        assert_eq!(
            route
                .serving(SPTS_PROGRAM_ID)
                .unwrap()
                .dash_window_segments()
                .len(),
            4
        );
        assert_eq!(first.strong_count(), 0);
        assert_eq!(in_flight.dash_window_segments().len(), 1);
        assert!(in_flight.retained_servings().is_empty());
    }

    /// #5246: replacing the route itself, over and over, frees the sessions too, and the
    /// numbering keeps counting.
    #[test]
    fn replaced_routes_free_their_sessions() {
        let mut route = reconnecting_route();
        let mut trunks = vec![session(&route, 1)];
        let mut newest = 1;
        for _ in 0..50 {
            let next = reconnecting_route();
            next.continue_from(&route);
            trunks.push(session(&next, 1));
            route.retire();
            route = next;
            let first = route.window_segments(SPTS_PROGRAM_ID)[0].place.number;
            assert!(first > newest);
            newest = first;
        }
        assert!(live(&trunks) <= RETAINED_WINDOW + 2, "{}", live(&trunks));
        session(&route, RETAINED_WINDOW as u32);
        let serving = route.serving(SPTS_PROGRAM_ID).expect("published");
        assert_eq!(serving.dash_window_segments().len(), RETAINED_WINDOW);
        assert_eq!(live(&trunks), 0, "a full window later none is left");
    }

    /// #5246: a program of the replaced route that is never announced again is freed when its
    /// time is up, and still numbers above what it showed if it does come back.
    #[tokio::test(start_paused = true)]
    async fn a_program_that_never_returns_after_a_replace_is_freed() {
        let old = reconnecting_route();
        let gone = session(&old, 2);
        let new = reconnecting_route();
        new.continue_from(&old);
        old.retire();
        drop(old);
        tokio::time::sleep(RETENTION - Duration::from_millis(100)).await;
        assert!(gone.strong_count() > 0);
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(gone.strong_count(), 0);
        session(&new, 1);
        assert_eq!(new.window_segments(SPTS_PROGRAM_ID)[0].place.number, 4);
        let serving = new.serving(SPTS_PROGRAM_ID).expect("published");
        assert_eq!(serving.dash_window_segments().len(), 1);
    }

    /// #5246: with a recorder, every run is archived across many swaps and no more Trunks stay
    /// than without one.
    #[tokio::test]
    async fn a_recorded_route_frees_its_sessions_and_archives_every_run() {
        const SESSIONS: u32 = 30;
        let tmp = dvr_test_dir("swaps");
        let route = reconnecting_route()
            .with_name("swaps")
            .with_dvr(dvr_config(&tmp, None).with_retention_periods(SESSIONS as usize));
        let mut trunks = Vec::new();
        for _ in 0..SESSIONS {
            trunks.push(session(&route, 1));
            route.drain_dvr().await;
        }
        assert!(live(&trunks) <= RETAINED_WINDOW + 2, "{}", live(&trunks));
        let seqs = archived_seqs(&tmp, "swaps");
        let expected: Vec<u32> = (0..SESSIONS).map(|n| 2 * n + 1).collect();
        assert_eq!(seqs, expected, "one segment a run, each open one skipped");
    }

    /// Read a Prometheus counter value by name+route label (0.0 if absent).
    fn dvr_failed_metric(route_label: &str) -> f64 {
        crate::prometheus::install()
            .render()
            .lines()
            .find(|l| l.starts_with("multimux_dvr_failed_total") && l.contains(route_label))
            .and_then(|l| l.rsplit(' ').next())
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or(0.0)
    }

    /// Audit r07-C4 (#1083): `await_trunk_change` returns only once the first
    /// program is bound to a *different* `Trunk`, and the first program is the
    /// lowest-numbered one, not whichever the map happens to yield.
    #[tokio::test]
    async fn await_trunk_change_waits_for_a_different_trunk() {
        let route = Arc::new(RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(1))
                .with_part_target(std::time::Duration::from_millis(250))
                .with_window_segments(4),
        ));
        let high = test_trunk();
        route.publish_program(ProgramId::new(5), Arc::clone(&high));
        let low = test_trunk();
        route.publish_program(ProgramId::new(2), Arc::clone(&low));
        let first = route.await_first_trunk().await;
        assert!(Arc::ptr_eq(&first, &low), "program 2 is the first program");

        // Still the same Trunk: the wait does not complete.
        let pending = tokio::time::timeout(
            std::time::Duration::from_millis(100),
            route.await_trunk_change(&low),
        )
        .await;
        assert!(pending.is_err(), "no change yet");

        let waiter = {
            let route = Arc::clone(&route);
            let low = Arc::clone(&low);
            tokio::spawn(async move { route.await_trunk_change(&low).await })
        };
        // The source reconnects: slot released, a fresh Trunk takes over.
        route.release_program(ProgramId::new(2), &low);
        let replacement = test_trunk();
        route.publish_program(ProgramId::new(2), Arc::clone(&replacement));
        let seen = tokio::time::timeout(std::time::Duration::from_secs(10), waiter)
            .await
            .expect("the wait completes after the replacement")
            .unwrap();
        assert!(Arc::ptr_eq(&seen, &replacement));
    }
}

#[cfg(all(test, feature = "whip", feature = "whep"))]
mod instance_token_tests {
    use super::super::next_instance_token;

    #[test]
    fn the_instance_token_follows_the_wall_clock_and_never_repeats() {
        let before_ms = u64::try_from(jiff::Timestamp::now().as_millisecond()).expect("after 1970");
        let a = next_instance_token();
        let b = next_instance_token();
        assert!(b > a);
        assert!(a >= before_ms);
    }
}
