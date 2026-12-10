use super::*;

#[test]
fn host_control_tune_apdu_surfaces_notification_via_driver() {
    use dvb_ci::objects::host_control::Tune;

    let mut d = driver_with_sessions();
    let hc_nb = HOST_CONTROL_SESSION;
    d.take_notifications(); // drop handshake notifications

    // Module (CAM) sends a Tune request on its host_control session.
    let tune = Tune {
        length_form: dvb_ci::length::LengthForm::Minimal,
        network_id: 0x1122,
        original_network_id: 0x3344,
        transport_stream_id: 0x5566,
        service_id: 0x7788,
    };
    feed(&mut d, r_apdu(hc_nb, &ser(&tune)));

    // The runtime surfaces the decoded HostControl(Tune) notification.
    let notes = d.take_notifications();
    assert!(
        notes.contains(&Notification::HostControl(HostControlEvent::Tune {
            network_id: 0x1122,
            original_network_id: 0x3344,
            transport_stream_id: 0x5566,
            service_id: 0x7788,
        })),
        "expected HostControl(Tune) notification, got {notes:?}"
    );
}

#[test]
fn padded_tune_from_the_cam_surfaces_an_error_notification() {
    let mut d = driver_with_sessions();
    d.take_notifications();
    // Tune: 9F 84 00, length 9 (one byte over the fixed 8), then 9 bytes.
    let padded = [
        0x9F, 0x84, 0x00, 0x09, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0xEE,
    ];
    feed(&mut d, r_apdu(HOST_CONTROL_SESSION, &padded));
    let notes = d.take_notifications();
    assert!(
        notes.iter().any(
            |n| matches!(n, Notification::Error { detail } if detail.contains("trailing bytes"))
        ),
        "expected an Error notification naming the trailing bytes, got {notes:?}"
    );
    assert!(
        !notes
            .iter()
            .any(|n| matches!(n, Notification::HostControl(_))),
        "a refused tune must not also surface as a HostControl event: {notes:?}"
    );
}

#[test]
fn malformed_mmi_apdu_from_the_cam_surfaces_an_error_notification() {
    let mut d = driver_with_sessions();
    d.take_notifications();
    // enq (9F 88 07) with a 1-byte body: shorter than its fixed prefix.
    feed(&mut d, r_apdu(MMI_SESSION, &[0x9F, 0x88, 0x07, 0x01, 0x00]));
    let notes = d.take_notifications();
    assert!(
        notes
            .iter()
            .any(|n| matches!(n, Notification::Error { .. })),
        "expected an Error notification, got {notes:?}"
    );
}

#[test]
fn profile_reply_advertises_host_control() {
    use broadcast_core::Parse;
    use dvb_ci::objects::resource_manager::{Profile, ProfileEnq};
    use dvb_ci::resource::{HOST_CONTROL, RESOURCE_MANAGER};

    let mut d = Driver::new(MockCaDevice::new([]), DRIVER, Arc::new(|| None));
    d.init().unwrap();
    feed(&mut d, vec![tags::C_T_C_REPLY, 0x01, 0x01]);
    feed(
        &mut d,
        r_data(
            1,
            &ser(&dvb_ci::spdu::OpenSessionRequest {
                length_form: dvb_ci::length::LengthForm::Minimal,
                resource: RESOURCE_MANAGER,
            }),
        ),
    );
    // Module → profile_enq on the RM session → host replies with its profile.
    feed(&mut d, r_apdu(RM_SESSION, &ser(&ProfileEnq::default())));

    // Find the host's `profile` reply (tag 9F 80 11) in the written frames and
    // confirm it lists HOST_CONTROL.
    let want = dvb_ci::tag::PROFILE.to_bytes();
    let found = d.device().ops.iter().any(|op| {
        if let DeviceOp::Write(w) = op
            && let Some(pos) = w.windows(3).position(|x| x == want)
            && let Ok(p) = Profile::parse(&w[pos..])
        {
            return p.resources.contains(&HOST_CONTROL);
        }
        false
    });
    assert!(found, "profile reply must advertise HOST_CONTROL");
}

#[test]
fn mmi_menu_answ_and_answ_are_byte_exact_on_the_mmi_session() {
    use dvb_ci::objects::mmi_high::{Answ, AnswId, MenuAnsw};

    let mut d = driver_with_sessions();
    let mmi_nb = MMI_SESSION;

    // menu_answ(choice_ref = 2): the driver method must put the exact dvb-ci
    // MenuAnsw serialization on the wire, on the MMI session.
    d.mmi_menu_answer(2).unwrap();
    d.device_mut().inbound.push_back(sb());
    d.pump(Duration::from_millis(10)).unwrap();
    assert_apdu_on_session(
        &d,
        mmi_nb,
        &ser(&MenuAnsw {
            length_form: dvb_ci::length::LengthForm::Minimal,
            choice_ref: 2,
        }),
    );

    // answ(answer, "1234"): byte-exact Answ serialization on the MMI session.
    d.mmi_enquiry_answer(b"1234").unwrap();
    d.device_mut().inbound.push_back(sb());
    d.pump(Duration::from_millis(10)).unwrap();
    assert_apdu_on_session(
        &d,
        mmi_nb,
        &ser(&Answ {
            length_form: dvb_ci::length::LengthForm::Minimal,
            answ_id: AnswId::Answer,
            text_chars: b"1234",
        }),
    );
}

#[test]
fn post_reset_einval_is_retried_until_the_slot_is_running() {
    let clock = TestClock::new();
    let mut d = not_running_driver(&clock, 3);
    d.init().unwrap();
    clock.advance(SETTLE + Duration::from_millis(100));
    for _ in 0..10 {
        d.pump(Duration::from_millis(10))
            .expect("a not-yet-RUNNING slot (EINVAL) must be retried, not reported");
        if create_tc_count(&d) == 1 {
            break;
        }
        clock.advance(Duration::from_millis(300));
    }
    assert_eq!(d.device().refused, 3, "the three refusals were consumed");
    assert_eq!(create_tc_count(&d), 1, "Create_T_C delivered exactly once");
}

#[test]
fn post_reset_einval_is_reported_once_the_grace_window_has_passed() {
    let clock = TestClock::new();
    let mut d = not_running_driver(&clock, u32::MAX);
    let start = clock.0.get();
    d.init().unwrap();
    clock.advance(SETTLE + Duration::from_millis(100));
    let mut failure = None;
    for _ in 0..80 {
        match d.pump(Duration::from_millis(10)) {
            Ok(_) => clock.advance(Duration::from_millis(300)),
            Err(e) => {
                failure = Some(e);
                break;
            }
        }
    }
    let e = failure.expect("a slot that never runs must eventually be reported");
    assert_eq!(e.kind(), io::ErrorKind::InvalidInput);
    assert!(
        clock.0.get() >= start + SETTLE + SLOT_READY_GRACE,
        "reported before the grace window ended"
    );
    assert_eq!(create_tc_count(&d), 0);
}

#[test]
fn requery_armed_before_the_handshake_sends_nothing() {
    let clock = TestClock::new();
    let mut d =
        Driver::new(MockCaDevice::new([]), DRIVER, Arc::new(|| None)).with_clock(clock.as_fn());
    d.set_requery_interval(Duration::from_secs(10));
    d.init().unwrap();
    for _ in 0..40 {
        clock.advance(Duration::from_secs(1));
        d.pump(Duration::from_millis(100)).unwrap();
    }
    let ca_pmt_tag = [0x9F, 0x80, 0x32];
    let ca_pmt_writes = d
        .device()
        .ops
        .iter()
        .filter(|op| matches!(op, DeviceOp::Write(w) if w.windows(3).any(|x| x == ca_pmt_tag)))
        .count();
    assert_eq!(
        ca_pmt_writes, 0,
        "re-query wrote a ca_pmt before any service"
    );
}

#[test]
fn reset_does_not_block_pump() {
    let clock = TestClock::new();
    let mut d = settling_driver(&clock);
    let t = std::time::Instant::now();
    d.init().unwrap();
    d.pump(Duration::from_millis(10)).unwrap();
    assert!(t.elapsed() < Duration::from_secs(1), "reset/pump blocked");
    assert_eq!(d.device().inner.ops[0], DeviceOp::Reset);
}

#[test]
fn no_transport_traffic_until_settle_elapsed() {
    let clock = TestClock::new();
    let mut d = settling_driver(&clock);
    d.device_mut()
        .inner
        .inbound
        .push_back(vec![tags::C_T_C_REPLY, 0x01, 0x01]);
    d.init().unwrap();
    for _ in 0..5 {
        clock.advance(Duration::from_millis(500));
        d.pump(Duration::from_millis(10)).unwrap();
    }
    // t = 2.5 s < 3 s: still quiet, and the module frame is unread.
    assert_eq!(create_tc_writes(&d), 0);
    assert_eq!(
        d.device().inner.inbound.len(),
        1,
        "frame read while settling"
    );

    clock.advance(Duration::from_millis(600));
    d.pump(Duration::from_millis(10)).unwrap();
    assert_eq!(create_tc_writes(&d), 1);

    let mut z = Driver::new(MockCaDevice::new([]), DRIVER, Arc::new(|| None));
    z.init().unwrap();
    assert_eq!(
        d.device().inner.written()[..3],
        z.device().written()[..3],
        "post-settle Create_T_C differs from the zero-settle sequence"
    );
    // And the pump then proceeds normally: the queued reply was consumed
    // by that same post-settle pump.
    assert!(d.device().inner.inbound.is_empty());
}

#[test]
fn second_reset_restarts_settle() {
    let clock = TestClock::new();
    let mut d = settling_driver(&clock);
    d.init().unwrap();
    clock.advance(Duration::from_secs(2));
    d.pump(Duration::from_millis(10)).unwrap();
    d.init().unwrap(); // second reset at t = 2 s -> deadline 5 s
    clock.advance(Duration::from_secs(2)); // t = 4 s: past the first deadline
    d.pump(Duration::from_millis(10)).unwrap();
    assert_eq!(create_tc_writes(&d), 0, "first deadline wrongly honoured");
    clock.advance(Duration::from_millis(1500)); // t = 5.5 s
    d.pump(Duration::from_millis(10)).unwrap();
    assert_eq!(create_tc_writes(&d), 1);
}

#[test]
fn an_absent_slot_read_inside_the_settle_window_is_not_a_removal() {
    let clock = TestClock::new();
    let mut d = settling_driver(&clock);
    d.device_mut().inner.slot.module_present = false;
    d.init().unwrap();
    d.take_notifications();
    let queries = slot_queries(&d);

    clock.advance(Duration::from_millis(500));
    d.pump(Duration::from_millis(10)).unwrap();
    clock.advance(Duration::from_millis(500));
    d.pump(Duration::from_millis(10)).unwrap();
    assert!(slot_queries(&d) > queries, "the slot is still sampled");
    assert!(d.take_notifications().is_empty());

    d.device_mut().inner.slot.module_present = true;
    clock.advance(Duration::from_millis(500));
    d.pump(Duration::from_millis(10)).unwrap();
    assert!(
        d.take_notifications().is_empty(),
        "the module reappearing is no insertion"
    );
    assert_eq!(create_tc_writes(&d), 0, "still inside the settle window");
    let resets = d
        .device()
        .inner
        .ops
        .iter()
        .filter(|o| matches!(o, DeviceOp::Reset))
        .count();
    assert_eq!(resets, 1, "no second Init");

    clock.advance(SETTLE);
    d.pump(Duration::from_millis(10)).unwrap();
    assert_eq!(create_tc_writes(&d), 1, "sent once, after the window");
}

#[test]
fn a_module_pulled_through_the_settle_window_is_removed_at_expiry() {
    let clock = TestClock::new();
    let mut d = settling_driver(&clock);
    d.pump(Duration::from_millis(10)).unwrap();
    d.device_mut().inner.slot.module_present = false;
    d.init().unwrap();
    d.take_notifications();
    clock.advance(Duration::from_millis(500));
    d.pump(Duration::from_millis(10)).unwrap();
    assert!(d.take_notifications().is_empty());

    clock.advance(SETTLE);
    d.pump(Duration::from_millis(10)).unwrap();
    let notes = d.take_notifications();
    assert!(
        notes
            .iter()
            .any(|n| matches!(n, Notification::HotPlug(HotPlug::CamRemoved))),
        "{notes:?}"
    );
    assert_eq!(
        create_tc_writes(&d),
        0,
        "nothing is written to an empty slot"
    );
}

#[test]
fn an_absent_slot_read_after_the_settle_window_is_a_removal() {
    let clock = TestClock::new();
    let mut d = settling_driver(&clock);
    d.init().unwrap();
    d.take_notifications();
    clock.advance(SETTLE + Duration::from_millis(100));
    d.pump(Duration::from_millis(10)).unwrap();
    d.take_notifications();

    d.device_mut().inner.slot.module_present = false;
    clock.advance(Duration::from_millis(100));
    d.pump(Duration::from_millis(10)).unwrap();
    let notes = d.take_notifications();
    assert!(
        notes
            .iter()
            .any(|n| matches!(n, Notification::HotPlug(HotPlug::CamRemoved))),
        "{notes:?}"
    );
}

#[test]
fn an_absent_read_after_a_present_one_inside_the_window_is_a_removal() {
    let clock = TestClock::new();
    let mut d = settling_driver(&clock);
    d.init().unwrap();
    d.take_notifications();
    clock.advance(Duration::from_millis(500));
    d.pump(Duration::from_millis(10)).unwrap();

    d.device_mut().inner.slot.module_present = false;
    clock.advance(Duration::from_millis(500));
    d.pump(Duration::from_millis(10)).unwrap();
    let notes = d.take_notifications();
    assert!(
        notes
            .iter()
            .any(|n| matches!(n, Notification::HotPlug(HotPlug::CamRemoved))),
        "{notes:?}"
    );
    assert_eq!(create_tc_writes(&d), 0);
}

#[test]
fn init_drives_reset_slotinfo_and_create_tc_to_device() {
    let mut d = Driver::new(MockCaDevice::new([]), DRIVER, Arc::new(|| None));
    d.init().unwrap();
    let ops = &d.device().ops;
    assert_eq!(ops[0], DeviceOp::Reset);
    assert_eq!(ops[1], DeviceOp::SlotInfo);
    assert!(matches!(&ops[2], DeviceOp::Write(w) if w[0] == tags::CREATE_T_C));
}

#[test]
fn reads_reply_then_polls_on_pump() {
    // Script the module accepting the connection.
    let dev = MockCaDevice::new([vec![tags::C_T_C_REPLY, 0x01, 0x01]]);
    let clock = TestClock::new();
    let mut d = Driver::new(dev, DRIVER, Arc::new(|| None)).with_clock(clock.as_fn());
    d.init().unwrap();
    // first pump reads the C_T_C_Reply (activates the connection)
    assert!(d.pump(Duration::from_millis(100)).unwrap());
    // r10-W-21: `pump` now measures real (simulated, via TestClock)
    // elapsed time rather than trusting the `timeout` argument, so the
    // test advances the clock by the same amount `timeout` used to
    // stand in for.
    clock.advance(Duration::from_millis(100));
    // next pump has nothing to read → ticks → emits a poll write
    assert!(!d.pump(Duration::from_millis(100)).unwrap());
    let last = d.device().ops.last().unwrap();
    assert!(matches!(last, DeviceOp::Write(w) if w.first() == Some(&tags::DATA_LAST)));
}

#[test]
fn pump_advances_the_stack_clock_by_real_elapsed_time_not_by_timeout() {
    let dev = MockCaDevice::new([vec![tags::C_T_C_REPLY, 0x01, 0x01]]);
    let clock = TestClock::new();
    let mut d = Driver::new(dev, DRIVER, Arc::new(|| None)).with_clock(clock.as_fn());
    d.init().unwrap();
    assert!(d.pump(Duration::from_secs(1)).unwrap());

    // Only 1ms of (simulated) real time actually passed, even though
    // `timeout` claims a full second — nowhere near the 100ms poll
    // cadence, so no poll write should go out.
    clock.advance(Duration::from_millis(1));
    assert!(!d.pump(Duration::from_secs(1)).unwrap());
    assert!(
        d.device().ops.last().is_none_or(|op| !matches!(
            op,
            DeviceOp::Write(w) if w.first() == Some(&tags::DATA_LAST)
        )),
        "must not poll after only 1ms of real elapsed time, regardless of the 1s `timeout` argument"
    );

    clock.advance(Duration::from_millis(100));
    assert!(!d.pump(Duration::from_secs(1)).unwrap());
    let last = d.device().ops.last().unwrap();
    assert!(matches!(last, DeviceOp::Write(w) if w.first() == Some(&tags::DATA_LAST)));
}

#[test]
fn cam_insert_edge_emits_cam_present_once_and_redrives_handshake() {
    let mut dev = MockCaDevice::new([]);
    dev.slot = SlotInfo {
        num: 0,
        module_ready: false,
        module_present: false,
    };
    let mut d = Driver::new(dev, DRIVER, Arc::new(|| None));
    d.init().unwrap();
    // The first-ever slot observation only establishes the baseline
    // (absent) — it must not itself claim a hot-plug edge.
    let notes = d.take_notifications();
    assert!(
        !notes.contains(&Notification::HotPlug(HotPlug::CamPresent)),
        "baseline observation must not fire CamPresent, got {notes:?}"
    );
    let resets_before = d
        .device()
        .ops
        .iter()
        .filter(|o| **o == DeviceOp::Reset)
        .count();

    // Module physically inserted and ready.
    d.device_mut().slot = SlotInfo {
        num: 0,
        module_ready: true,
        module_present: true,
    };
    d.pump(Duration::from_millis(10)).unwrap();

    let notes = d.take_notifications();
    let cam_present_count = notes
        .iter()
        .filter(|n| **n == Notification::HotPlug(HotPlug::CamPresent))
        .count();
    assert_eq!(
        cam_present_count, 1,
        "expected exactly one CamPresent, got {notes:?}"
    );
    // Handshake re-driven: a fresh Reset, and the last write is CREATE_T_C.
    let resets_after = d
        .device()
        .ops
        .iter()
        .filter(|o| **o == DeviceOp::Reset)
        .count();
    assert_eq!(
        resets_after,
        resets_before + 1,
        "expected one fresh Reset on re-insert"
    );
    assert!(
        matches!(d.device().ops.last(), Some(DeviceOp::Write(w)) if w[0] == tags::CREATE_T_C),
        "expected the handshake re-driven (CREATE_T_C written), got {:?}",
        d.device().ops.last()
    );
}

#[test]
fn cam_remove_edge_emits_cam_removed_and_re_insert_re_handshakes() {
    let mut d = driver_with_sessions();
    d.take_notifications();

    // Module physically removed.
    d.device_mut().slot.module_present = false;
    d.pump(Duration::from_millis(10)).unwrap();
    let notes = d.take_notifications();
    assert!(
        notes.contains(&Notification::HotPlug(HotPlug::CamRemoved)),
        "expected CamRemoved, got {notes:?}"
    );

    // Session state was torn down: the MMI session from
    // `driver_with_sessions` no longer exists on the fresh stack, so an
    // answer to it now errors instead of silently going nowhere.
    d.mmi_menu_answer(0).unwrap();
    let notes = d.take_notifications();
    assert!(
        notes
            .iter()
            .any(|n| matches!(n, Notification::Error { .. })),
        "expected no open MMI session after teardown, got {notes:?}"
    );

    // Re-insert: a fresh handshake starts (Reset + CamPresent).
    let resets_before = d
        .device()
        .ops
        .iter()
        .filter(|o| **o == DeviceOp::Reset)
        .count();
    d.device_mut().slot.module_present = true;
    d.device_mut().slot.module_ready = true;
    d.pump(Duration::from_millis(10)).unwrap();
    let notes = d.take_notifications();
    assert!(
        notes.contains(&Notification::HotPlug(HotPlug::CamPresent)),
        "expected CamPresent on re-insert, got {notes:?}"
    );
    let resets_after = d
        .device()
        .ops
        .iter()
        .filter(|o| **o == DeviceOp::Reset)
        .count();
    assert_eq!(resets_after, resets_before + 1, "expected a fresh Reset");
}

#[test]
fn module_reset_keeps_the_callers_utc_clock() {
    use crate::event::Action;
    use dvb_ci::objects::date_time::{DateTimeEnq, UTC_TIME_LEN};
    use dvb_ci::resource::DATE_TIME;

    const FIRST_SECS: i64 = 1_702_839_374;
    const SECOND_SECS: i64 = 0;
    let state = Arc::new(std::sync::atomic::AtomicI64::new(FIRST_SECS));
    let clock_state = Arc::clone(&state);
    let clock = Arc::new(move || {
        jiff::Timestamp::from_second(clock_state.load(std::sync::atomic::Ordering::SeqCst)).ok()
    });
    let mut dev = MockCaDevice::new([]);
    dev.slot = SlotInfo {
        num: 0,
        module_ready: true,
        module_present: true,
    };
    let mut d = Driver::new(dev, DRIVER, clock);
    d.init().unwrap();
    feed(&mut d, vec![tags::C_T_C_REPLY, 0x01, 0x01]);

    let enq = ser(&DateTimeEnq {
        length_form: dvb_ci::length::LengthForm::Minimal,
        response_interval: 0,
    });
    let utc_reply = |d: &mut Driver<MockCaDevice>| {
        d.stack.bind_session_for_test(10, DATE_TIME);
        let actions = d.stack.handle(Event::Readable(&r_apdu(10, &enq)));
        actions.iter().find_map(|action| match action {
            Action::Write(bytes) if bytes.len() >= UTC_TIME_LEN => {
                let tail = &bytes[bytes.len() - UTC_TIME_LEN..];
                Some(<[u8; UTC_TIME_LEN]>::try_from(tail).expect("five bytes"))
            }
            _ => None,
        })
    };
    assert_eq!(
        utc_reply(&mut d),
        Some([0xEB, 0x87, 0x18, 0x56, 0x14]),
        "MJD 60295 = 0xEB87 and 18:56:14 = 0x18 0x56 0x14"
    );

    // Physical remove, then re-insert: `handle_slot_info` calls
    // `reset_module_state`, which must rebuild the stack with this same
    // Arc clock source.
    d.device_mut().slot.module_present = false;
    d.pump(Duration::from_millis(10)).unwrap();
    d.device_mut().slot.module_present = true;
    d.pump(Duration::from_millis(10)).unwrap();
    feed(&mut d, vec![tags::C_T_C_REPLY, 0x01, 0x01]);

    state.store(SECOND_SECS, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(
        utc_reply(&mut d),
        Some([0x9E, 0x8B, 0x00, 0x00, 0x00]),
        "the reset stack must still read the caller's clock"
    );
}

#[test]
fn slot_status_unchanged_across_polls_emits_no_hotplug_notifications() {
    let mut d = Driver::new(MockCaDevice::new([]), DRIVER, Arc::new(|| None));
    d.init().unwrap();
    d.take_notifications();

    for _ in 0..5 {
        d.pump(Duration::from_millis(10)).unwrap();
    }
    let notes = d.take_notifications();
    assert!(
        !notes.iter().any(|n| matches!(
            n,
            Notification::HotPlug(HotPlug::CamPresent | HotPlug::CamRemoved)
        )),
        "unchanged slot status must not emit hot-plug notifications, got {notes:?}"
    );
}

#[test]
fn ca_info_caid_set_change_infers_card_inserted_then_changed() {
    use dvb_ci::objects::ca_info::CaInfo;

    let mut d = driver_with_sessions();
    d.take_notifications();

    // First ca_info: no CAIDs (baseline only, no notification).
    feed(
        &mut d,
        r_apdu(
            CA_SESSION,
            &ser(&CaInfo {
                length_form: dvb_ci::length::LengthForm::Minimal,
                ca_system_ids: vec![],
            }),
        ),
    );
    let notes = d.take_notifications();
    assert!(
        !notes.iter().any(|n| matches!(
            n,
            Notification::HotPlug(
                HotPlug::CardInserted | HotPlug::CardChanged | HotPlug::CardRemoved
            )
        )),
        "first ca_info must only establish the baseline, got {notes:?}"
    );

    // CAID set becomes populated: card inserted.
    feed(
        &mut d,
        r_apdu(
            CA_SESSION,
            &ser(&CaInfo {
                length_form: dvb_ci::length::LengthForm::Minimal,
                ca_system_ids: vec![0x0B00],
            }),
        ),
    );
    let notes = d.take_notifications();
    assert!(
        notes.contains(&Notification::HotPlug(HotPlug::CardInserted)),
        "expected CardInserted, got {notes:?}"
    );

    // CAID set changes to a different non-empty set: card changed.
    feed(
        &mut d,
        r_apdu(
            CA_SESSION,
            &ser(&CaInfo {
                length_form: dvb_ci::length::LengthForm::Minimal,
                ca_system_ids: vec![0x1800],
            }),
        ),
    );
    let notes = d.take_notifications();
    assert!(
        notes.contains(&Notification::HotPlug(HotPlug::CardChanged)),
        "expected CardChanged, got {notes:?}"
    );
}

#[test]
fn ca_pmt_reply_descrambling_transition_infers_card_present_then_removed() {
    use dvb_ci::objects::ca_pmt_reply::{CaEnable, CaPmtReply};

    fn reply(ca_enable: Option<CaEnable>) -> CaPmtReply {
        CaPmtReply {
            reserved_ca_enable: Default::default(),
            reserved_version: Default::default(),
            length_form: dvb_ci::length::LengthForm::Minimal,
            program_number: 1,
            version_number: 1,
            current_next_indicator: true,
            ca_enable,
            streams: vec![],
        }
    }

    let mut d = driver_with_sessions();
    d.take_notifications();

    // Baseline: descrambling not (yet) possible.
    feed(&mut d, r_apdu(CA_SESSION, &ser(&reply(None))));
    let notes = d.take_notifications();
    assert!(
        !notes.iter().any(|n| matches!(
            n,
            Notification::HotPlug(HotPlug::CardInserted | HotPlug::CardRemoved)
        )),
        "first ca_pmt_reply must only establish the baseline, got {notes:?}"
    );

    // false -> true: card-present inference.
    feed(
        &mut d,
        r_apdu(CA_SESSION, &ser(&reply(Some(CaEnable::Possible)))),
    );
    let notes = d.take_notifications();
    assert!(
        notes.contains(&Notification::HotPlug(HotPlug::CardInserted)),
        "expected CardInserted, got {notes:?}"
    );

    // true -> false: card removed.
    feed(&mut d, r_apdu(CA_SESSION, &ser(&reply(None))));
    let notes = d.take_notifications();
    assert!(
        notes.contains(&Notification::HotPlug(HotPlug::CardRemoved)),
        "expected CardRemoved, got {notes:?}"
    );
}

#[test]
fn ca_pmt_reply_surfaces_typed_ca_enable() {
    use dvb_ci::objects::ca_pmt_reply::{CaEnable, CaPmtReply};

    let mut d = driver_with_sessions();
    d.take_notifications();

    // `CA_enable` = 0x03 (possible under conditions, technical dialogue) —
    // EN 50221 §8.4.3.5 Table 26.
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
                ca_enable: Some(CaEnable::PossibleTechnicalDialogue),
                streams: vec![],
            }),
        ),
    );
    let notes = d.take_notifications();
    assert!(
        notes.contains(&Notification::CaPmtReply {
            program_number: 7,
            ca_enable: Some(CaEnable::PossibleTechnicalDialogue),
            descrambling_ok: true,
        }),
        "expected typed ca_enable on CaPmtReply, got {notes:?}"
    );
}
