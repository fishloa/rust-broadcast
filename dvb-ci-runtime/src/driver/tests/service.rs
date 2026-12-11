use super::*;

#[test]
fn ca_pmt_reply_flag_clear_surfaces_none() {
    use dvb_ci::objects::ca_pmt_reply::CaPmtReply;

    let mut d = driver_with_sessions();
    d.take_notifications();

    // Programme `CA_enable_flag` clear -> no programme-level status given
    // — EN 50221 §8.4.3.5 Table 26.
    feed(
        &mut d,
        r_apdu(
            CA_SESSION,
            &ser(&CaPmtReply {
                reserved_ca_enable: Default::default(),
                reserved_version: Default::default(),
                length_form: dvb_ci::length::LengthForm::Minimal,
                program_number: 7,
                version_number: 1,
                current_next_indicator: true,
                ca_enable: None,
                streams: vec![],
            }),
        ),
    );
    let notes = d.take_notifications();
    assert!(
        notes.contains(&Notification::CaPmtReply {
            program_number: 7,
            ca_enable: None,
            descrambling_ok: false,
        }),
        "expected ca_enable None on flag-clear CaPmtReply, got {notes:?}"
    );
}

#[test]
fn mmi_no_card_text_infers_card_removed() {
    use dvb_ci::objects::mmi_high::Enq;

    let mut d = driver_with_sessions();
    d.take_notifications();

    feed(
        &mut d,
        r_apdu(
            MMI_SESSION,
            &ser(&Enq {
                reserved: Default::default(),
                length_form: dvb_ci::length::LengthForm::Minimal,
                blind_answer: false,
                answer_text_length: 0,
                text_chars: b"NO CARD detected - please insert your smart card",
            }),
        ),
    );

    let notes = d.take_notifications();
    assert!(
        notes.contains(&Notification::HotPlug(HotPlug::CardRemoved)),
        "expected CardRemoved inferred from MMI 'no card' text, got {notes:?}"
    );
}

#[test]
fn mmi_card_keyword_heuristic_is_edge_triggered() {
    use dvb_ci::objects::mmi_high::Enq;

    let enq = |text: &'static [u8]| {
        r_apdu(
            MMI_SESSION,
            &ser(&Enq {
                reserved: Default::default(),
                length_form: dvb_ci::length::LengthForm::Minimal,
                blind_answer: false,
                answer_text_length: 0,
                text_chars: text,
            }),
        )
    };
    let mut d = driver_with_sessions();
    d.take_notifications();
    let count = |notes: &[Notification], hp: HotPlug| {
        notes
            .iter()
            .filter(|n| **n == Notification::HotPlug(hp))
            .count()
    };

    // The same "no card" prompt three times: one CardRemoved, not three.
    for _ in 0..3 {
        feed(&mut d, enq(b"No card - please insert your smart card"));
    }
    let notes = d.take_notifications();
    assert_eq!(count(&notes, HotPlug::CardRemoved), 1, "{notes:?}");
    assert_eq!(count(&notes, HotPlug::CardInserted), 0);

    // A present-card prompt is an edge: one CardInserted, then silence.
    for _ in 0..2 {
        feed(&mut d, enq(b"Your entitlement is valid"));
    }
    let notes = d.take_notifications();
    assert_eq!(count(&notes, HotPlug::CardInserted), 1, "{notes:?}");
    assert_eq!(count(&notes, HotPlug::CardRemoved), 0);

    // Back to absent: a fresh edge, reported once.
    feed(&mut d, enq(b"Card removed"));
    feed(&mut d, enq(b"Card removed"));
    let notes = d.take_notifications();
    assert_eq!(count(&notes, HotPlug::CardRemoved), 1, "{notes:?}");
}

#[test]
fn pump_hotplug_delivers_cam_present_via_closure_exactly_once() {
    let mut dev = MockCaDevice::new([]);
    dev.slot = SlotInfo {
        num: 0,
        module_ready: false,
        module_present: false,
    };
    let mut d = Driver::new(dev, DRIVER, Arc::new(|| None));
    d.init().unwrap();
    d.take_notifications(); // drop the baseline observation

    // Module physically inserted and ready.
    d.device_mut().slot = SlotInfo {
        num: 0,
        module_ready: true,
        module_present: true,
    };

    let mut seen = Vec::new();
    d.pump_hotplug(Duration::from_millis(10), |hp| seen.push(hp))
        .unwrap();

    assert_eq!(
        seen,
        vec![HotPlug::CamPresent],
        "expected the closure to receive HotPlug::CamPresent exactly once, got {seen:?}"
    );
}

#[test]
fn add_service_builds_and_sends_ca_pmt_matching_builder_oracle() {
    use broadcast_core::Parse;

    let mut d = driver_with_sessions();
    d.take_notifications();

    let pmt_bytes = build_ca_pmt_fixture(1546);
    let pmt = PmtSection::parse(&pmt_bytes).unwrap();

    d.add_service(&pmt).unwrap();
    d.device_mut().inbound.push_back(sb());
    d.pump(Duration::from_millis(10)).unwrap();

    // Oracle: the same PMT built directly via dvb_ci::builder::build_ca_pmt
    // with `Only` (first-ever service on an empty managed set) +
    // `ok_descrambling`.
    let expected = build_ca_pmt(&pmt, CaPmtListManagement::Only, CaPmtCmdId::OkDescrambling)
        .to_bytes()
        .unwrap();
    assert_apdu_on_session(&d, CA_SESSION, &expected);

    // The service was recorded with its ES/CA PIDs.
    let svc = d
        .managed_ca()
        .services()
        .get(&1546)
        .expect("program_number 1546 must be tracked after add_service");
    assert_eq!(
        svc.es_pids,
        vec![Pid::from_const(0x0100), Pid::from_const(0x0101)]
    );
    assert_eq!(
        svc.ca_pids,
        vec![Pid::from_const(0x0064), Pid::from_const(0x0065)]
    );
    assert_eq!(svc.cmd, CaPmtCmdId::OkDescrambling);
    assert_eq!(svc.last_ca_enable, None);
}

#[test]
fn add_service_rejects_pmt_without_ca_descriptor() {
    use broadcast_core::Parse;

    let mut d = driver_with_sessions();
    let pmt_bytes = build_clear_pmt_fixture(999);
    let pmt = PmtSection::parse(&pmt_bytes).unwrap();

    let err = d.add_service(&pmt).unwrap_err();
    assert!(
        matches!(
            err,
            CaError::NoCaDescriptor {
                program_number: 999
            }
        ),
        "expected NoCaDescriptor{{program_number: 999}}, got {err:?}"
    );
    assert!(
        d.managed_ca().services().is_empty(),
        "a rejected PMT must not be recorded"
    );
}

#[test]
fn requery_tick_serialize_failure_errors_from_pump_instead_of_panicking() {
    use broadcast_core::Parse;

    let clock = TestClock::new();
    let mut d = driver_with_sessions().with_clock(clock.as_fn());

    // A healthy service through the public path (feeds its CaInfo like
    // `requery_timer_resends_ca_pmt_then_reply_change_emits_one_entitlement`).
    let good_bytes = build_ca_pmt_fixture(1);
    let good = PmtSection::parse(&good_bytes).unwrap();
    assert_eq!(good.program_number, 1, "fixture precondition");
    d.add_service(&good).unwrap();

    // The corrupt service, recorded via the same internals
    // `add_service` uses (its raw bytes cannot be written by the
    // serializer, so they never reach the stored set through the
    // public path).
    let pmt_bytes = build_ca_pmt_fixture(1546);
    let pmt = PmtSection::parse(&pmt_bytes).unwrap();
    let built = d
        .build_ca_pmt_filtered(
            &pmt,
            CaPmtListManagement::Update,
            CaPmtCmdId::OkDescrambling,
        )
        .to_bytes()
        .expect("fixture precondition: the good PMT encodes");
    let corrupt_raw = pmt_bytes[..pmt_bytes.len() - 6].to_vec();
    d.managed.record(
        1546,
        managed::service_of(&pmt, CaPmtCmdId::OkDescrambling, built, corrupt_raw),
    );
    d.take_notifications();
    // Drain every queued host write with module T_SBs (the transport
    // flushes one write per module turn, #337; `feed`'s tail leaves
    // handshake writes and `add_service` added one more).
    for _ in 0..16 {
        d.device_mut().inbound.push_back(sb());
        d.pump(Duration::from_millis(10)).unwrap();
    }
    d.set_requery_interval(Duration::from_secs(5));

    // Advance past the interval and pump idle: the timer fires, the
    // healthy service's re-query pair goes out, and the corrupt one
    // fails its re-parse — an Err out of `pump`, not a panic.
    clock.advance(Duration::from_secs(5));
    let err = d
        .pump(Duration::ZERO)
        .expect_err("re-query of a corrupt stored PMT must error, not panic");
    assert!(
        matches!(
            err.get_ref(),
            Some(e) if e.downcast_ref::<CaError>()
                .is_some_and(|ca| matches!(ca, CaError::PmtParse(_)))
        ),
        "expected CaError::PmtParse from the corrupt stored bytes, got {err:?}"
    );
    assert!(
        err.to_string().contains("stored PMT re-parse failed"),
        "error must name the re-parse failure, got: {err}"
    );
    // Sticky-but-not-swallowing: the failure was returned after the
    // healthy pair went out this tick; drain it, and the NEXT fire
    // re-detects the same corrupt stored bytes (never silently quiet).
    assert!(d.pump(Duration::ZERO).is_ok());
    clock.advance(Duration::from_secs(5));
    let err2 = d
        .pump(Duration::ZERO)
        .expect_err("the corrupt service must fail every re-query");
    assert!(
        err2.to_string().contains("stored PMT re-parse failed"),
        "failure must persist, got: {err2}"
    );
}

#[test]
fn add_service_serialize_failure_returns_err_instead_of_panicking() {
    let mut d = driver_with_sessions();
    d.managed.set_cam_caids([0x0B00u16].into_iter().collect());
    let pmt = corrupt_ca_section_ctor();
    let err = d
        .add_service(&pmt)
        .expect_err("a ca_pmt with no valid encoding must error, not panic");
    assert!(
        matches!(err, CaError::Serialize(_)),
        "expected CaError::Serialize, got {err:?}"
    );
    assert!(
        d.managed_ca().services().is_empty(),
        "a rejected PMT must not be recorded"
    );
}

#[test]
fn add_service_second_call_uses_add_list_management() {
    use broadcast_core::Parse;

    let mut d = driver_with_sessions();
    d.take_notifications();

    let pmt1_bytes = build_ca_pmt_fixture(1546);
    let pmt1 = PmtSection::parse(&pmt1_bytes).unwrap();
    d.add_service(&pmt1).unwrap();
    d.device_mut().inbound.push_back(sb());
    d.pump(Duration::from_millis(10)).unwrap();

    let pmt2_bytes = build_ca_pmt_fixture(1547);
    let pmt2 = PmtSection::parse(&pmt2_bytes).unwrap();
    d.add_service(&pmt2).unwrap();
    d.device_mut().inbound.push_back(sb());
    d.pump(Duration::from_millis(10)).unwrap();

    // Second service joins an already-active set → `Add`, not `Only`.
    let expected2 = build_ca_pmt(&pmt2, CaPmtListManagement::Add, CaPmtCmdId::OkDescrambling)
        .to_bytes()
        .unwrap();
    assert_apdu_on_session(&d, CA_SESSION, &expected2);

    assert_eq!(d.managed_ca().services().len(), 2);
}

#[test]
fn add_service_filters_ca_descriptors_to_cam_advertised_caids() {
    use broadcast_core::Parse;
    use dvb_ci::objects::ca_info::CaInfo;

    let mut d = driver_with_sessions();
    d.take_notifications();

    // CAM advertises ONLY Viaccess (0x0500); the PMT carries both
    // Viaccess and Nagravision (0x1800) programme-level CA_descriptors.
    feed(
        &mut d,
        r_apdu(
            CA_SESSION,
            &ser(&CaInfo {
                length_form: dvb_ci::length::LengthForm::Minimal,
                ca_system_ids: vec![0x0500],
            }),
        ),
    );
    d.take_notifications();

    let pmt_bytes = build_ca_pmt_fixture_two_caids(1560);
    let pmt = PmtSection::parse(&pmt_bytes).unwrap();

    // Oracle: `dvb_ci::builder::build_ca_pmt_for_caids` — the exact
    // filter the raw `descramble` path already applies
    // (`CiStack::build_ca_pmt_bytes`) — vs. the unfiltered `build_ca_pmt`
    // a pre-fix `add_service` sent.
    let expected_filtered = dvb_ci::builder::build_ca_pmt_for_caids(
        &pmt,
        &[0x0500],
        CaPmtListManagement::Only,
        CaPmtCmdId::OkDescrambling,
    )
    .to_bytes()
    .unwrap();
    let unfiltered = build_ca_pmt(&pmt, CaPmtListManagement::Only, CaPmtCmdId::OkDescrambling)
        .to_bytes()
        .unwrap();
    assert_ne!(
        expected_filtered, unfiltered,
        "precondition: the fixture's two CAIDs must make filtered != unfiltered"
    );
    let sends_filtered_before = count_apdu_on_session(&d, CA_SESSION, &expected_filtered);
    let sends_unfiltered_before = count_apdu_on_session(&d, CA_SESSION, &unfiltered);

    d.add_service(&pmt).unwrap();
    d.device_mut().inbound.push_back(sb());
    d.pump(Duration::from_millis(10)).unwrap();

    assert_eq!(
        count_apdu_on_session(&d, CA_SESSION, &expected_filtered),
        sends_filtered_before + 1,
        "add_service must send the CAID-filtered ca_pmt"
    );
    assert_eq!(
        count_apdu_on_session(&d, CA_SESSION, &unfiltered),
        sends_unfiltered_before,
        "add_service must NOT send the unfiltered ca_pmt once the CAM's CAIDs are known"
    );
}

#[test]
fn requery_timer_filters_ca_descriptors_to_cam_advertised_caids() {
    use broadcast_core::Parse;
    use dvb_ci::objects::ca_info::CaInfo;

    let clock = TestClock::new();
    let mut d = driver_with_sessions().with_clock(clock.as_fn());
    // #1032: re-query is opt-in (REQUERY_DEFAULT = Duration::ZERO) —
    // enable it explicitly to exercise the timer.
    d.set_requery_interval(Duration::from_secs(10));
    d.take_notifications();

    let pmt_bytes = build_ca_pmt_fixture_two_caids(1561);
    let pmt = PmtSection::parse(&pmt_bytes).unwrap();
    // add_service before any ca_info is known: unfiltered, per the
    // documented fallback (no CAID info to filter against yet).
    d.add_service(&pmt).unwrap();
    d.device_mut().inbound.push_back(sb());
    clock.advance(Duration::from_millis(10));
    d.pump(Duration::from_millis(10)).unwrap();

    // The CAM's ca_info now arrives, advertising only Viaccess (0x0500).
    feed(
        &mut d,
        r_apdu(
            CA_SESSION,
            &ser(&CaInfo {
                length_form: dvb_ci::length::LengthForm::Minimal,
                ca_system_ids: vec![0x0500],
            }),
        ),
    );
    d.take_notifications();

    // #1032: the timer resends a `list_management = update` PAIR —
    // `query` then `ok_descrambling` — both CAID-filtered (#1067).
    let expected_query_filtered = dvb_ci::builder::build_ca_pmt_for_caids(
        &pmt,
        &[0x0500],
        CaPmtListManagement::Update,
        CaPmtCmdId::Query,
    )
    .to_bytes()
    .unwrap();
    let expected_ok_filtered = dvb_ci::builder::build_ca_pmt_for_caids(
        &pmt,
        &[0x0500],
        CaPmtListManagement::Update,
        CaPmtCmdId::OkDescrambling,
    )
    .to_bytes()
    .unwrap();
    let unfiltered_query = build_ca_pmt(&pmt, CaPmtListManagement::Update, CaPmtCmdId::Query)
        .to_bytes()
        .unwrap();
    let unfiltered_ok = build_ca_pmt(
        &pmt,
        CaPmtListManagement::Update,
        CaPmtCmdId::OkDescrambling,
    )
    .to_bytes()
    .unwrap();
    assert_ne!(
        expected_query_filtered, unfiltered_query,
        "precondition: the fixture's two CAIDs must make filtered != unfiltered (query)"
    );
    assert_ne!(
        expected_ok_filtered, unfiltered_ok,
        "precondition: the fixture's two CAIDs must make filtered != unfiltered (ok_descrambling)"
    );
    let sends_query_before = count_apdu_on_session(&d, CA_SESSION, &expected_query_filtered);
    let sends_ok_before = count_apdu_on_session(&d, CA_SESSION, &expected_ok_filtered);
    let sends_unfiltered_query_before = count_apdu_on_session(&d, CA_SESSION, &unfiltered_query);
    let sends_unfiltered_ok_before = count_apdu_on_session(&d, CA_SESSION, &unfiltered_ok);

    clock.advance(Duration::from_secs(11));
    d.pump(Duration::from_secs(11)).unwrap();
    feed(&mut d, sb());

    assert_eq!(
        count_apdu_on_session(&d, CA_SESSION, &expected_query_filtered),
        sends_query_before + 1,
        "the re-query `query` half must be CAID-filtered to the CAM's advertised CAIDs"
    );
    assert_eq!(
        count_apdu_on_session(&d, CA_SESSION, &expected_ok_filtered),
        sends_ok_before + 1,
        "the re-query `ok_descrambling` half must be CAID-filtered to the CAM's advertised CAIDs"
    );
    assert_eq!(
        count_apdu_on_session(&d, CA_SESSION, &unfiltered_query),
        sends_unfiltered_query_before,
        "the re-query resend must NOT be the unfiltered `query` ca_pmt"
    );
    assert_eq!(
        count_apdu_on_session(&d, CA_SESSION, &unfiltered_ok),
        sends_unfiltered_ok_before,
        "the re-query resend must NOT be the unfiltered `ok_descrambling` ca_pmt"
    );
}

#[test]
fn set_cat_computes_emm_pids_as_cat_inter_ca_info_caids() {
    use broadcast_core::Parse;
    use dvb_ci::objects::ca_info::CaInfo;
    use dvb_si::tables::cat::CatSection;

    let mut d = driver_with_sessions();
    d.take_notifications();

    // ca_info arrives first: the CAM advertises CAIDs 0x0648, 0x0100.
    feed(
        &mut d,
        r_apdu(
            CA_SESSION,
            &ser(&CaInfo {
                length_form: dvb_ci::length::LengthForm::Minimal,
                ca_system_ids: vec![0x0648, 0x0100],
            }),
        ),
    );
    d.take_notifications();

    // CAT maps 0x0648 -> 0x1FF0 (advertised) and 0x0500 -> 0x1FF1 (not
    // advertised by this CAM).
    let mut descriptors = Vec::new();
    descriptors.extend_from_slice(&ca_descriptor(0x0648, Pid::from_const(0x1FF0)));
    descriptors.extend_from_slice(&ca_descriptor(0x0500, Pid::from_const(0x1FF1)));
    let cat_bytes = build_cat_fixture(&descriptors);
    let cat = CatSection::parse(&cat_bytes).unwrap();

    d.set_cat(&cat).unwrap();

    assert_eq!(
        d.emm_pids(),
        &[Pid::from_const(0x1FF0)],
        "0x0500 -> 0x1FF1 must be excluded: the CAM never advertised CAID 0x0500"
    );
}

#[test]
fn set_cat_before_ca_info_is_not_an_error_and_recomputes_once_ca_info_arrives() {
    use broadcast_core::Parse;
    use dvb_ci::objects::ca_info::CaInfo;
    use dvb_si::tables::cat::CatSection;

    let mut d = driver_with_sessions();
    d.take_notifications();

    let mut descriptors = Vec::new();
    descriptors.extend_from_slice(&ca_descriptor(0x0648, Pid::from_const(0x1FF0)));
    descriptors.extend_from_slice(&ca_descriptor(0x0500, Pid::from_const(0x1FF1)));
    let cat_bytes = build_cat_fixture(&descriptors);
    let cat = CatSection::parse(&cat_bytes).unwrap();

    // set_cat with no ca_info observed yet: not an error, emm_pids stays
    // empty (nothing to intersect against).
    d.set_cat(&cat).unwrap();
    assert!(
        d.emm_pids().is_empty(),
        "emm_pids must be empty before any ca_info arrives, got {:?}",
        d.emm_pids()
    );

    // ca_info now arrives: emm_pids recomputes against the CAT stored
    // earlier, without a second set_cat call.
    feed(
        &mut d,
        r_apdu(
            CA_SESSION,
            &ser(&CaInfo {
                length_form: dvb_ci::length::LengthForm::Minimal,
                ca_system_ids: vec![0x0648, 0x0100],
            }),
        ),
    );
    d.take_notifications();

    assert_eq!(
        d.emm_pids(),
        &[Pid::from_const(0x1FF0)],
        "emm_pids must recompute once ca_info arrives, using the CAT stored by the earlier set_cat"
    );
}

#[test]
fn set_cat_emm_pids_dedups_when_two_caids_share_one_emm_pid() {
    use broadcast_core::Parse;
    use dvb_ci::objects::ca_info::CaInfo;
    use dvb_si::tables::cat::CatSection;

    let mut d = driver_with_sessions();
    d.take_notifications();

    // CAM advertises both CAIDs.
    feed(
        &mut d,
        r_apdu(
            CA_SESSION,
            &ser(&CaInfo {
                length_form: dvb_ci::length::LengthForm::Minimal,
                ca_system_ids: vec![0x0648, 0x0100],
            }),
        ),
    );
    d.take_notifications();

    // CAT maps BOTH CAIDs to the SAME EMM PID.
    let mut descriptors = Vec::new();
    descriptors.extend_from_slice(&ca_descriptor(0x0648, Pid::from_const(0x1FF0)));
    descriptors.extend_from_slice(&ca_descriptor(0x0100, Pid::from_const(0x1FF0)));
    let cat_bytes = build_cat_fixture(&descriptors);
    let cat = CatSection::parse(&cat_bytes).unwrap();

    d.set_cat(&cat).unwrap();

    assert_eq!(
        d.emm_pids(),
        &[Pid::from_const(0x1FF0)],
        "0x1FF0 must appear exactly once even though two CAM-advertised CAIDs map to it, got {:?}",
        d.emm_pids()
    );
}

#[test]
fn descramble_pids_is_the_union_of_active_services_es_pids() {
    use broadcast_core::Parse;

    let mut d = driver_with_sessions();
    d.take_notifications();

    assert!(
        d.descramble_pids().is_empty(),
        "no service added yet: descramble_pids must be empty"
    );

    let pmt1_bytes = build_ca_pmt_fixture(1546);
    let pmt1 = PmtSection::parse(&pmt1_bytes).unwrap();
    d.add_service(&pmt1).unwrap();
    d.device_mut().inbound.push_back(sb());
    d.pump(Duration::from_millis(10)).unwrap();

    assert_eq!(
        d.descramble_pids(),
        &[Pid::from_const(0x0100), Pid::from_const(0x0101)]
    );

    let pmt2_bytes = build_ca_pmt_fixture_distinct_pids(1547);
    let pmt2 = PmtSection::parse(&pmt2_bytes).unwrap();
    d.add_service(&pmt2).unwrap();
    d.device_mut().inbound.push_back(sb());
    d.pump(Duration::from_millis(10)).unwrap();

    // Union of both programmes' ES PIDs, sorted.
    assert_eq!(
        d.descramble_pids(),
        &[
            Pid::from_const(0x0100),
            Pid::from_const(0x0101),
            Pid::from_const(0x0200),
            Pid::from_const(0x0201)
        ],
        "descramble_pids must be the union across both added services"
    );
}

#[test]
fn requery_timer_resends_ca_pmt_then_reply_change_emits_one_entitlement() {
    use broadcast_core::Parse;
    use dvb_ci::objects::ca_pmt_reply::CaEnable;

    let clock = TestClock::new();
    let mut d = driver_with_sessions().with_clock(clock.as_fn());
    // #1032: re-query is opt-in (REQUERY_DEFAULT = Duration::ZERO) —
    // enable it explicitly to exercise the timer.
    d.set_requery_interval(Duration::from_secs(10));
    d.take_notifications();

    let pmt_bytes = build_ca_pmt_fixture(1546);
    let pmt = PmtSection::parse(&pmt_bytes).unwrap();
    d.add_service(&pmt).unwrap();
    d.device_mut().inbound.push_back(sb());
    clock.advance(Duration::from_millis(10));
    d.pump(Duration::from_millis(10)).unwrap();
    d.take_notifications();

    // The initial `add_service` send is `ok_descrambling` — assert it
    // happened, so the test proves the resend below (a distinct `query`
    // cmd_id) is a genuinely different wire message, not the same bytes.
    let expected_initial_ca_pmt =
        build_ca_pmt(&pmt, CaPmtListManagement::Only, CaPmtCmdId::OkDescrambling)
            .to_bytes()
            .unwrap();
    assert_apdu_on_session(&d, CA_SESSION, &expected_initial_ca_pmt);

    // #1032: the re-query timer resends a `list_management = update`
    // PAIR — `query` (to solicit a fresh `ca_pmt_reply`) immediately
    // followed by `ok_descrambling` (so descrambling is never left
    // barred, EN 50221 §8.4.3.5, whether or not the CAM answers the
    // query) — never the pre-fix `only`/`first` + `query` alone.
    let expected_query = build_ca_pmt(&pmt, CaPmtListManagement::Update, CaPmtCmdId::Query)
        .to_bytes()
        .unwrap();
    let expected_ok_descrambling = build_ca_pmt(
        &pmt,
        CaPmtListManagement::Update,
        CaPmtCmdId::OkDescrambling,
    )
    .to_bytes()
    .unwrap();
    let query_sends_before = count_apdu_on_session(&d, CA_SESSION, &expected_query);
    let ok_sends_before = count_apdu_on_session(&d, CA_SESSION, &expected_ok_descrambling);

    let mut all_notes = Vec::new();

    // Reply 1: not entitled (baseline — first-ever reply for this
    // program; `descrambling_ok` is derived: `NotPossibleNoEntitlement`
    // is not in the "possible" set, so `false`).
    feed(
        &mut d,
        r_apdu(
            CA_SESSION,
            &ser(&ca_pmt_reply_for(
                1546,
                Some(CaEnable::NotPossibleNoEntitlement),
            )),
        ),
    );
    all_notes.extend(d.take_notifications());

    // Advance the clock past the 10s re-query interval: a single pump
    // ticks the stack with elapsed = 11s (nothing readable this turn),
    // which the #763 Task 5 re-query timer picks up and queues the
    // tracked service's `query`+`ok_descrambling` pair for resend (EN
    // 50221 §8.4.3.4 Table 25). EN 50221's link is half-duplex — this
    // tick's own keep-alive poll already claimed the turn, so the pair
    // is written across the module's next two `T_SB`s (the #337
    // one-write-per-turn rule), same as any other queued host write in
    // this test suite.
    clock.advance(Duration::from_secs(11));
    d.pump(Duration::from_secs(11)).unwrap();
    all_notes.extend(d.take_notifications());
    feed(&mut d, sb());

    assert_eq!(
        count_apdu_on_session(&d, CA_SESSION, &expected_query),
        query_sends_before + 1,
        "expected the re-query timer to resend the `query` half exactly once"
    );
    assert_eq!(
        count_apdu_on_session(&d, CA_SESSION, &expected_ok_descrambling),
        ok_sends_before + 1,
        "expected the re-query timer to resend the `ok_descrambling` half exactly once"
    );

    // Reply 2: the CAM's re-evaluated answer to the re-query says
    // descrambling is now possible.
    feed(
        &mut d,
        r_apdu(
            CA_SESSION,
            &ser(&ca_pmt_reply_for(1546, Some(CaEnable::Possible))),
        ),
    );
    all_notes.extend(d.take_notifications());

    let hits = all_notes
        .iter()
        .filter(|n| {
            matches!(
                n,
                Notification::Entitlement {
                    program_number: 1546,
                    ca_enable: CaEnable::Possible,
                    descrambling_ok: true,
                }
            )
        })
        .count();
    assert_eq!(
        hits, 1,
        "expected exactly one Entitlement{{program_number:1546, ca_enable:Possible, descrambling_ok:true}}, got {all_notes:?}"
    );
}

#[test]
fn requery_timer_unchanged_reply_across_two_requeries_emits_no_entitlement() {
    use broadcast_core::Parse;
    use dvb_ci::objects::ca_pmt_reply::CaEnable;

    let mut d = driver_with_sessions();
    // #1032: re-query is opt-in (REQUERY_DEFAULT = Duration::ZERO) —
    // enable it explicitly so the loop below exercises real re-queries.
    d.set_requery_interval(Duration::from_secs(10));
    d.take_notifications();

    let pmt_bytes = build_ca_pmt_fixture(1547);
    let pmt = PmtSection::parse(&pmt_bytes).unwrap();
    d.add_service(&pmt).unwrap();
    d.device_mut().inbound.push_back(sb());
    d.pump(Duration::from_millis(10)).unwrap();
    d.take_notifications();

    // Baseline reply: descrambling possible. First-ever reply — this
    // establishes the baseline and DOES emit once (per the transition
    // rule); drop it so the loop below only asserts on the re-queries.
    feed(
        &mut d,
        r_apdu(
            CA_SESSION,
            &ser(&ca_pmt_reply_for(1547, Some(CaEnable::Possible))),
        ),
    );
    d.take_notifications();

    // Two re-queries, the CAM replying with the SAME unchanged status
    // both times: no Entitlement either time (negative control).
    for _ in 0..2 {
        d.pump(Duration::from_secs(11)).unwrap();
        d.take_notifications();
        feed(
            &mut d,
            r_apdu(
                CA_SESSION,
                &ser(&ca_pmt_reply_for(1547, Some(CaEnable::Possible))),
            ),
        );
        let notes = d.take_notifications();
        assert!(
            !notes
                .iter()
                .any(|n| matches!(n, Notification::Entitlement { .. })),
            "unchanged status across a re-query must not emit Entitlement, got {notes:?}"
        );
    }
}

#[test]
fn requery_reply_withdrawn_to_none_emits_no_entitlement() {
    use broadcast_core::Parse;
    use dvb_ci::objects::ca_pmt_reply::CaEnable;

    let mut d = driver_with_sessions();
    d.take_notifications();

    let pmt_bytes = build_ca_pmt_fixture(1548);
    let pmt = PmtSection::parse(&pmt_bytes).unwrap();
    d.add_service(&pmt).unwrap();
    d.device_mut().inbound.push_back(sb());
    d.pump(Duration::from_millis(10)).unwrap();
    d.take_notifications();

    // Baseline: descrambling possible (drop the baseline Entitlement).
    feed(
        &mut d,
        r_apdu(
            CA_SESSION,
            &ser(&ca_pmt_reply_for(1548, Some(CaEnable::Possible))),
        ),
    );
    d.take_notifications();

    // Programme `CA_enable_flag` now clear (`None`) — status withdrawn.
    // Per the transition rule this NEVER emits Entitlement (#726 HotPlug
    // covers the coarse withdrawal signal instead).
    feed(
        &mut d,
        r_apdu(CA_SESSION, &ser(&ca_pmt_reply_for(1548, None))),
    );
    let notes = d.take_notifications();
    assert!(
        !notes
            .iter()
            .any(|n| matches!(n, Notification::Entitlement { .. })),
        "ca_enable transitioning to None must not emit Entitlement, got {notes:?}"
    );
}

#[test]
fn requery_disabled_by_default_sends_nothing() {
    use broadcast_core::Parse;

    // #1032: no `set_requery_interval` call at all — `REQUERY_DEFAULT`
    // (`Duration::ZERO`) must leave re-query off by default (it stays opt-in
    // although the `query` + `ok_descrambling` pair is hardware-verified).
    let mut d = driver_with_sessions();
    d.take_notifications();

    let pmt_bytes = build_ca_pmt_fixture(1549);
    let pmt = PmtSection::parse(&pmt_bytes).unwrap();
    d.add_service(&pmt).unwrap();
    d.device_mut().inbound.push_back(sb());
    d.pump(Duration::from_millis(10)).unwrap();

    // Count the `update`-variant bytes — the ones the timer would
    // resend if enabled — not the `only` bytes `add_service` sent.
    let expected_query = build_ca_pmt(&pmt, CaPmtListManagement::Update, CaPmtCmdId::Query)
        .to_bytes()
        .unwrap();
    let expected_ok_descrambling = build_ca_pmt(
        &pmt,
        CaPmtListManagement::Update,
        CaPmtCmdId::OkDescrambling,
    )
    .to_bytes()
    .unwrap();
    let query_sends_before = count_apdu_on_session(&d, CA_SESSION, &expected_query);
    let ok_sends_before = count_apdu_on_session(&d, CA_SESSION, &expected_ok_descrambling);

    // Even a very long tick must not trigger a re-query by default.
    d.pump(Duration::from_secs(1_000_000)).unwrap();
    feed(&mut d, sb());
    feed(&mut d, sb());
    assert_eq!(
        count_apdu_on_session(&d, CA_SESSION, &expected_query),
        query_sends_before,
        "the default (Duration::ZERO) must never send a re-query `query`"
    );
    assert_eq!(
        count_apdu_on_session(&d, CA_SESSION, &expected_ok_descrambling),
        ok_sends_before,
        "the default (Duration::ZERO) must never send a re-query `ok_descrambling`"
    );
}

#[test]
fn set_requery_interval_zero_disables_resend_after_being_enabled() {
    use broadcast_core::Parse;

    let mut d = driver_with_sessions();
    // Enable, then explicitly disable again — proves `Duration::ZERO`
    // works as an override, not merely as an unexercised default.
    d.set_requery_interval(Duration::from_secs(5));
    d.set_requery_interval(Duration::ZERO);
    d.take_notifications();

    let pmt_bytes = build_ca_pmt_fixture(1549);
    let pmt = PmtSection::parse(&pmt_bytes).unwrap();
    d.add_service(&pmt).unwrap();
    d.device_mut().inbound.push_back(sb());
    d.pump(Duration::from_millis(10)).unwrap();

    // Count the `update`-variant bytes — the ones the timer would resend
    // if it fired — not the `only` bytes `add_service` sent (both are
    // `cmd_id = ok_descrambling`; they differ only in `list_management`).
    let expected_ca_pmt = build_ca_pmt(
        &pmt,
        CaPmtListManagement::Update,
        CaPmtCmdId::OkDescrambling,
    )
    .to_bytes()
    .unwrap();
    let sends_before = count_apdu_on_session(&d, CA_SESSION, &expected_ca_pmt);

    // Even a very long tick must not trigger a re-query once disabled.
    d.pump(Duration::from_secs(1000)).unwrap();
    feed(&mut d, sb());
    feed(&mut d, sb());

    let sends_after = count_apdu_on_session(&d, CA_SESSION, &expected_ca_pmt);
    assert_eq!(
        sends_after, sends_before,
        "Duration::ZERO must disable the re-query resend"
    );
}

#[test]
fn requery_timer_resends_every_active_service_not_just_one() {
    use broadcast_core::Parse;

    let clock = TestClock::new();
    let mut d = driver_with_sessions().with_clock(clock.as_fn());
    // #1032: re-query is opt-in (REQUERY_DEFAULT = Duration::ZERO) —
    // enable it explicitly to exercise the timer.
    d.set_requery_interval(Duration::from_secs(10));
    d.take_notifications();

    // Two services on the managed set: 1546 (`Only`, first-ever) and
    // 1547 (`Add`, joining the active set).
    let pmt1_bytes = build_ca_pmt_fixture(1546);
    let pmt1 = PmtSection::parse(&pmt1_bytes).unwrap();
    d.add_service(&pmt1).unwrap();
    d.device_mut().inbound.push_back(sb());
    clock.advance(Duration::from_millis(10));
    d.pump(Duration::from_millis(10)).unwrap();

    let pmt2_bytes = build_ca_pmt_fixture(1547);
    let pmt2 = PmtSection::parse(&pmt2_bytes).unwrap();
    d.add_service(&pmt2).unwrap();
    d.device_mut().inbound.push_back(sb());
    clock.advance(Duration::from_millis(10));
    d.pump(Duration::from_millis(10)).unwrap();
    d.take_notifications();

    // The `update`-variant PAIR the re-query timer rebuilds for each
    // service (#1032: `list_management = update`, `query` then
    // `ok_descrambling`, for every active service — `update` acts only
    // at programme level per EN 50221 §8.4.3.4, so unlike the pre-fix
    // `first`/`more`/`last` scheme it needs no position bookkeeping).
    let expected1_query = build_ca_pmt(&pmt1, CaPmtListManagement::Update, CaPmtCmdId::Query)
        .to_bytes()
        .unwrap();
    let expected1_ok = build_ca_pmt(
        &pmt1,
        CaPmtListManagement::Update,
        CaPmtCmdId::OkDescrambling,
    )
    .to_bytes()
    .unwrap();
    let expected2_query = build_ca_pmt(&pmt2, CaPmtListManagement::Update, CaPmtCmdId::Query)
        .to_bytes()
        .unwrap();
    let expected2_ok = build_ca_pmt(
        &pmt2,
        CaPmtListManagement::Update,
        CaPmtCmdId::OkDescrambling,
    )
    .to_bytes()
    .unwrap();
    let sends_before1_query = count_apdu_on_session(&d, CA_SESSION, &expected1_query);
    let sends_before1_ok = count_apdu_on_session(&d, CA_SESSION, &expected1_ok);
    let sends_before2_query = count_apdu_on_session(&d, CA_SESSION, &expected2_query);
    let sends_before2_ok = count_apdu_on_session(&d, CA_SESSION, &expected2_ok);

    // Advance the clock past the 10s re-query interval: this queues
    // BOTH services' `query`+`ok_descrambling` pairs (`requery_tick`
    // iterates the whole active set), but EN 50221's half-duplex link
    // (the #337 one-write-per-turn rule) only lets one out per turn —
    // feed enough `T_SB` acks to flush all four queued writes.
    clock.advance(Duration::from_secs(11));
    d.pump(Duration::from_secs(11)).unwrap();
    feed(&mut d, sb());
    feed(&mut d, sb());

    assert_eq!(
        count_apdu_on_session(&d, CA_SESSION, &expected1_query),
        sends_before1_query + 1,
        "expected service 1546's `query` resent exactly once on the shared tick"
    );
    assert_eq!(
        count_apdu_on_session(&d, CA_SESSION, &expected1_ok),
        sends_before1_ok + 1,
        "expected service 1546's `ok_descrambling` resent exactly once on the shared tick"
    );
    assert_eq!(
        count_apdu_on_session(&d, CA_SESSION, &expected2_query),
        sends_before2_query + 1,
        "expected service 1547's `query` resent exactly once on the shared tick"
    );
    assert_eq!(
        count_apdu_on_session(&d, CA_SESSION, &expected2_ok),
        sends_before2_ok + 1,
        "expected service 1547's `ok_descrambling` resent exactly once on the shared tick"
    );
}

#[test]
fn requery_after_remove_resends_only_the_surviving_service() {
    use broadcast_core::Parse;

    let clock = TestClock::new();
    let mut d = driver_with_sessions().with_clock(clock.as_fn());
    // #1032: re-query is opt-in (REQUERY_DEFAULT = Duration::ZERO) —
    // enable it explicitly to exercise the timer.
    d.set_requery_interval(Duration::from_secs(10));
    d.take_notifications();

    let pmt1_bytes = build_ca_pmt_fixture(1546);
    let pmt1 = PmtSection::parse(&pmt1_bytes).unwrap();
    d.add_service(&pmt1).unwrap();
    d.device_mut().inbound.push_back(sb());
    clock.advance(Duration::from_millis(10));
    d.pump(Duration::from_millis(10)).unwrap();

    let pmt2_bytes = build_ca_pmt_fixture_distinct_pids(1547);
    let pmt2 = PmtSection::parse(&pmt2_bytes).unwrap();
    d.add_service(&pmt2).unwrap();
    d.device_mut().inbound.push_back(sb());
    clock.advance(Duration::from_millis(10));
    d.pump(Duration::from_millis(10)).unwrap();

    // Remove 1546: 1547 is now the SOLE survivor.
    d.remove_service(1546).unwrap();
    d.device_mut().inbound.push_back(sb());
    clock.advance(Duration::from_millis(10));
    d.pump(Duration::from_millis(10)).unwrap();
    d.take_notifications();

    // The #765 bite (still relevant under #1032's `update`-based
    // resend): the timer must rebuild its re-query set from the CURRENT
    // active set on every tick, not a list frozen at `add_service` time
    // — so 1546 (removed) must never be resent, and 1547 (surviving)
    // must be resent as the `query`+`ok_descrambling` pair.
    let expected_survivor_query =
        build_ca_pmt(&pmt2, CaPmtListManagement::Update, CaPmtCmdId::Query)
            .to_bytes()
            .unwrap();
    let expected_survivor_ok = build_ca_pmt(
        &pmt2,
        CaPmtListManagement::Update,
        CaPmtCmdId::OkDescrambling,
    )
    .to_bytes()
    .unwrap();
    let expected_removed_query =
        build_ca_pmt(&pmt1, CaPmtListManagement::Update, CaPmtCmdId::Query)
            .to_bytes()
            .unwrap();
    let expected_removed_ok = build_ca_pmt(
        &pmt1,
        CaPmtListManagement::Update,
        CaPmtCmdId::OkDescrambling,
    )
    .to_bytes()
    .unwrap();
    let sends_survivor_query_before =
        count_apdu_on_session(&d, CA_SESSION, &expected_survivor_query);
    let sends_survivor_ok_before = count_apdu_on_session(&d, CA_SESSION, &expected_survivor_ok);
    let sends_removed_query_before = count_apdu_on_session(&d, CA_SESSION, &expected_removed_query);
    let sends_removed_ok_before = count_apdu_on_session(&d, CA_SESSION, &expected_removed_ok);

    clock.advance(Duration::from_secs(11));
    d.pump(Duration::from_secs(11)).unwrap();
    feed(&mut d, sb());

    assert_eq!(
        count_apdu_on_session(&d, CA_SESSION, &expected_survivor_query),
        sends_survivor_query_before + 1,
        "the surviving service's `query` must be re-sent"
    );
    assert_eq!(
        count_apdu_on_session(&d, CA_SESSION, &expected_survivor_ok),
        sends_survivor_ok_before + 1,
        "the surviving service's `ok_descrambling` must be re-sent"
    );
    assert_eq!(
        count_apdu_on_session(&d, CA_SESSION, &expected_removed_query),
        sends_removed_query_before,
        "the removed service's `query` must NOT be re-sent"
    );
    assert_eq!(
        count_apdu_on_session(&d, CA_SESSION, &expected_removed_ok),
        sends_removed_ok_before,
        "the removed service's `ok_descrambling` must NOT be re-sent"
    );
}

#[test]
fn remove_service_sends_update_not_selected_and_drops_from_managed_state() {
    use broadcast_core::Parse;

    let mut d = driver_with_sessions();
    d.take_notifications();

    // 1546 (`Only`, distinct PIDs 0x100/0x101) and 1547 (`Add`, distinct
    // PIDs 0x200/0x201) — distinct PID sets so removing 1546 is
    // observably different from removing 1547.
    let pmt1_bytes = build_ca_pmt_fixture(1546);
    let pmt1 = PmtSection::parse(&pmt1_bytes).unwrap();
    d.add_service(&pmt1).unwrap();
    d.device_mut().inbound.push_back(sb());
    d.pump(Duration::from_millis(10)).unwrap();

    let pmt2_bytes = build_ca_pmt_fixture_distinct_pids(1547);
    let pmt2 = PmtSection::parse(&pmt2_bytes).unwrap();
    d.add_service(&pmt2).unwrap();
    d.device_mut().inbound.push_back(sb());
    d.pump(Duration::from_millis(10)).unwrap();

    d.remove_service(1546).unwrap();
    d.device_mut().inbound.push_back(sb());
    d.pump(Duration::from_millis(10)).unwrap();

    // Oracle: the same PMT re-built directly via
    // dvb_ci::builder::build_ca_pmt with `Update`/`NotSelected` (EN 50221
    // §8.4.3.4 Table 25) — the exact bytes `remove_program` sends.
    let expected = build_ca_pmt(&pmt1, CaPmtListManagement::Update, CaPmtCmdId::NotSelected)
        .to_bytes()
        .unwrap();
    assert_apdu_on_session(&d, CA_SESSION, &expected);

    assert_eq!(
        d.descramble_pids(),
        &[Pid::from_const(0x0200), Pid::from_const(0x0201)],
        "1546's ES PIDs must be gone; 1547's must remain"
    );
    assert!(
        d.managed_ca().services().get(&1546).is_none(),
        "1546 must no longer be tracked"
    );
    assert!(
        d.managed_ca().services().get(&1547).is_some(),
        "1547 must remain tracked"
    );
}

#[test]
fn remove_service_of_untracked_program_is_a_no_op() {
    let mut d = driver_with_sessions();
    d.take_notifications();

    let ops_before = d.device().ops.len();
    d.remove_service(0xFFFF).unwrap();
    assert_eq!(
        d.device().ops.len(),
        ops_before,
        "removing an untracked program must not send anything to the device"
    );
    assert!(
        d.managed_ca().services().is_empty(),
        "removing an untracked program must not disturb the (empty) managed set"
    );
}

#[test]
fn cam_removed_edge_clears_managed_state() {
    use broadcast_core::Parse;
    use dvb_ci::objects::ca_info::CaInfo;
    use dvb_si::tables::cat::CatSection;

    let mut d = driver_with_sessions();
    d.take_notifications();

    let pmt_bytes = build_ca_pmt_fixture(1546);
    let pmt = PmtSection::parse(&pmt_bytes).unwrap();
    d.add_service(&pmt).unwrap();
    d.device_mut().inbound.push_back(sb());
    d.pump(Duration::from_millis(10)).unwrap();

    // Populate emm_pids too, via ca_info + set_cat, so the test proves
    // the fix clears more than just `services`.
    feed(
        &mut d,
        r_apdu(
            CA_SESSION,
            &ser(&CaInfo {
                length_form: dvb_ci::length::LengthForm::Minimal,
                ca_system_ids: vec![0x0648],
            }),
        ),
    );
    d.take_notifications();
    let mut descriptors = Vec::new();
    descriptors.extend_from_slice(&ca_descriptor(0x0648, Pid::from_const(0x1FF0)));
    let cat_bytes = build_cat_fixture(&descriptors);
    let cat = CatSection::parse(&cat_bytes).unwrap();
    d.set_cat(&cat).unwrap();

    assert!(
        !d.managed_ca().services().is_empty(),
        "precondition: a service is tracked"
    );
    assert!(
        !d.descramble_pids().is_empty(),
        "precondition: descramble_pids populated"
    );
    assert!(!d.emm_pids().is_empty(), "precondition: emm_pids populated");

    // Module physically removed: a CamRemoved hot-plug edge.
    d.device_mut().slot.module_present = false;
    d.pump(Duration::from_millis(10)).unwrap();
    let notes = d.take_notifications();
    assert!(
        notes.contains(&Notification::HotPlug(HotPlug::CamRemoved)),
        "expected CamRemoved, got {notes:?}"
    );

    assert!(
        d.managed_ca().services().is_empty(),
        "services must be cleared on CamRemoved"
    );
    assert!(
        d.descramble_pids().is_empty(),
        "descramble_pids must be cleared on CamRemoved"
    );
    assert!(
        d.emm_pids().is_empty(),
        "emm_pids must be cleared on CamRemoved"
    );
}

#[test]
fn update_service_not_managed_returns_not_managed_and_sends_nothing() {
    use broadcast_core::Parse;

    let mut d = driver_with_sessions();
    d.take_notifications();

    let pmt_bytes = build_clear_pmt_fixture(9999);
    let pmt = PmtSection::parse(&pmt_bytes).unwrap();

    let before = d.device().ops.len();
    let err = d
        .update_service(&pmt)
        .expect_err("unknown program must error");
    assert!(
        matches!(
            err,
            CaError::NotManaged {
                program_number: 9999
            }
        ),
        "got {err:?}"
    );
    assert_eq!(d.device().ops.len(), before, "must send nothing");
    assert!(d.managed_ca().services().is_empty());
}
