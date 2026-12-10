use super::*;

#[test]
fn update_service_no_ca_descriptor_leaves_record_unchanged() {
    use broadcast_core::Parse;

    let mut d = driver_with_sessions();
    d.take_notifications();

    let pmt_bytes = build_ca_pmt_fixture(1546);
    let pmt = PmtSection::parse(&pmt_bytes).unwrap();
    d.add_service(&pmt).unwrap();

    let svc_before = d.managed_ca().services().get(&1546).unwrap().clone();

    let clear_bytes = build_clear_pmt_fixture(1546);
    let clear_pmt = PmtSection::parse(&clear_bytes).unwrap();
    let err = d
        .update_service(&clear_pmt)
        .expect_err("CA-free PMT must error");
    assert!(
        matches!(
            err,
            CaError::NoCaDescriptor {
                program_number: 1546
            }
        ),
        "got {err:?}"
    );

    let svc_after = d.managed_ca().services().get(&1546).unwrap();
    assert_eq!(svc_before, *svc_after, "record must be unchanged");
}

#[test]
fn update_service_sends_one_update_ca_pmt_with_the_new_pids_and_replaces_only_that_record() {
    use broadcast_core::Parse;

    let mut d = driver_with_sessions();
    d.take_notifications();

    let a_bytes = build_ca_pmt_fixture(1546);
    let a = PmtSection::parse(&a_bytes).unwrap();
    d.add_service(&a).unwrap();
    d.device_mut().inbound.push_back(sb());
    d.pump(Duration::from_millis(10)).unwrap();

    let b_bytes = build_ca_pmt_fixture_dedicated_pcr(1547);
    let b = PmtSection::parse(&b_bytes).unwrap();
    d.add_service(&b).unwrap();
    d.device_mut().inbound.push_back(sb());
    d.pump(Duration::from_millis(10)).unwrap();

    let a_old_record = d.managed_ca().services().get(&1546).unwrap().clone();
    let b_record_before = d.managed_ca().services().get(&1547).unwrap().clone();
    assert_eq!(
        a_old_record.ca_pids,
        vec![Pid::from_const(0x0064), Pid::from_const(0x0065)],
        "fixture sanity: A starts on the 0x0064/0x0065 ECM PIDs"
    );

    // Same programme number, different ECM PIDs.
    let a2_bytes = build_ca_pmt_fixture_distinct_pids(1546);
    let a2 = PmtSection::parse(&a2_bytes).unwrap();
    let update = build_ca_pmt(&a2, CaPmtListManagement::Update, CaPmtCmdId::OkDescrambling)
        .to_bytes()
        .unwrap();
    let writes_before = d.device().ops.len();

    d.update_service(&a2).unwrap();
    d.device_mut().inbound.push_back(sb());
    d.pump(Duration::from_millis(10)).unwrap();

    // Exactly ONE update ca_pmt, on the CA session, and nothing else carrying a ca_pmt.
    assert_eq!(count_apdu_on_session(&d, CA_SESSION, &update), 1);
    let new_ca_pmt_writes = d.device().ops[writes_before..]
        .iter()
        .filter(
            |op| matches!(op, DeviceOp::Write(w) if w.windows(3).any(|x| x == [0x9F, 0x80, 0x32])),
        )
        .count();
    assert_eq!(new_ca_pmt_writes, 1, "exactly one ca_pmt APDU may be sent");

    // The update carries the new ECM PIDs and none of the old ones.
    let new_prog_ca = ca_descriptor(0x0500, Pid::from_const(0x0074));
    let old_prog_ca = ca_descriptor(0x0500, Pid::from_const(0x0064));
    assert!(update.windows(new_prog_ca.len()).any(|x| x == new_prog_ca));
    assert!(!update.windows(old_prog_ca.len()).any(|x| x == old_prog_ca));

    // A's record is replaced: new PIDs, new built bytes, new raw PMT.
    let a_new_record = d.managed_ca().services().get(&1546).unwrap();
    assert_eq!(
        a_new_record.ca_pids,
        vec![Pid::from_const(0x0074), Pid::from_const(0x0075)]
    );
    assert_eq!(a_new_record.built_ca_pmt, update);
    assert_ne!(a_new_record.built_ca_pmt, a_old_record.built_ca_pmt);
    assert_ne!(a_new_record.pmt_raw, a_old_record.pmt_raw);
    assert_eq!(
        a_new_record.pmt_raw, a2_bytes,
        "raw PMT must be the new section"
    );

    // B is untouched, and so is the size of the managed set.
    assert_eq!(
        *d.managed_ca().services().get(&1547).unwrap(),
        b_record_before
    );
    assert_eq!(d.managed_ca().services().len(), 2);
}

#[test]
fn remove_service_after_update_service_uses_the_new_pmt() {
    use broadcast_core::Parse;

    let mut d = driver_with_sessions();
    d.take_notifications();

    let a_bytes = build_ca_pmt_fixture(1546);
    let a = PmtSection::parse(&a_bytes).unwrap();
    d.add_service(&a).unwrap();
    d.device_mut().inbound.push_back(sb());
    d.pump(Duration::from_millis(10)).unwrap();
    let a2_bytes = build_ca_pmt_fixture_distinct_pids(1546);
    let a2 = PmtSection::parse(&a2_bytes).unwrap();
    d.update_service(&a2).unwrap();
    d.device_mut().inbound.push_back(sb());
    d.pump(Duration::from_millis(10)).unwrap();

    d.remove_service(1546).unwrap();
    d.device_mut().inbound.push_back(sb());
    d.pump(Duration::from_millis(10)).unwrap();

    let removal_new = build_ca_pmt(&a2, CaPmtListManagement::Update, CaPmtCmdId::NotSelected)
        .to_bytes()
        .unwrap();
    let removal_old = build_ca_pmt(&a, CaPmtListManagement::Update, CaPmtCmdId::NotSelected)
        .to_bytes()
        .unwrap();
    assert_ne!(
        removal_new, removal_old,
        "fixture sanity: the two PMTs differ"
    );
    assert_eq!(count_apdu_on_session(&d, CA_SESSION, &removal_new), 1);
    assert_eq!(count_apdu_on_session(&d, CA_SESSION, &removal_old), 0);
    assert!(d.managed_ca().services().is_empty());
}

#[test]
fn update_service_filters_caids_like_add_service() {
    use broadcast_core::Parse;

    let mut d = driver_with_sessions();
    d.take_notifications();

    let two_caids = build_ca_pmt_fixture_two_caids(1546);
    let pmt = PmtSection::parse(&two_caids).unwrap();
    d.add_service(&pmt).unwrap();
    let added = d
        .managed_ca()
        .services()
        .get(&1546)
        .unwrap()
        .built_ca_pmt
        .clone();

    d.update_service(&pmt).unwrap();
    let updated = d
        .managed_ca()
        .services()
        .get(&1546)
        .unwrap()
        .built_ca_pmt
        .clone();

    // Same filtering as add_service: identical bytes except the list_management byte.
    assert_eq!(added.len(), updated.len());
    let diff: Vec<usize> = (0..added.len())
        .filter(|&i| added[i] != updated[i])
        .collect();
    assert_eq!(
        diff.len(),
        1,
        "only list_management may differ, got offsets {diff:?}"
    );
    assert_eq!(updated[diff[0]], 0x05, "list_management must be update");
}

#[test]
fn update_service_serialize_failure_leaves_record_unchanged() {
    let mut d = driver_with_sessions();
    // add a managed service for program_number 1 first
    let pmt_bytes = build_ca_pmt_fixture(1);
    let pmt = PmtSection::parse(&pmt_bytes).unwrap();
    d.add_service(&pmt).unwrap();

    let svc_before = d.managed_ca().services().get(&1).unwrap().clone();

    let corrupt = corrupt_ca_section_ctor();
    let err = d
        .update_service(&corrupt)
        .expect_err("unencodable PMT must error");
    assert!(
        matches!(err, CaError::Serialize(_)),
        "expected CaError::Serialize, got {err:?}"
    );

    let svc_after = d.managed_ca().services().get(&1).unwrap();
    assert_eq!(svc_before, *svc_after, "record must be unchanged");
}

#[test]
fn add_service_without_an_open_ca_session_errors_and_records_nothing() {
    let mut d = Driver::new(MockCaDevice::new([]), DRIVER, Arc::new(|| None));
    let pmt_bytes = build_ca_pmt_fixture(1546);
    let pmt = PmtSection::parse(&pmt_bytes).unwrap();
    let result = d.add_service(&pmt);
    let wrote_ca_pmt = d.device().ops.iter().any(|op| match op {
        DeviceOp::Write(w) => w.windows(3).any(|x| x == [0x9F, 0x80, 0x32]),
        _ => false,
    });
    assert!(!wrote_ca_pmt, "precondition: nothing can have been sent");
    assert!(matches!(result, Err(CaError::NotSent { .. })), "{result:?}");
    assert!(d.managed_ca().services().is_empty());
}

#[test]
fn setup_timeout_is_followed_by_a_new_create_t_c() {
    let mut d = Driver::new(MockCaDevice::new([]), DRIVER, Arc::new(|| None));
    let clock = TestClock::new();
    d = d.with_clock(clock.as_fn());
    d.init().unwrap();
    for _ in 0..60 {
        clock.advance(Duration::from_millis(100));
        d.pump(Duration::from_millis(100)).unwrap();
    }
    let create_t_c = d
        .device()
        .ops
        .iter()
        .filter(|op| matches!(op, DeviceOp::Write(w) if w.first() == Some(&tags::CREATE_T_C)))
        .count();
    assert!(
        create_t_c > 1,
        "6 s of a silent CAM produced {create_t_c} Create_T_C"
    );
}

#[test]
fn readable_pumps_still_advance_the_requery_timer() {
    let clock = TestClock::new();
    let mut d = driver_with_sessions().with_clock(clock.as_fn());
    let pmt_bytes = build_ca_pmt_fixture(1546);
    let pmt = PmtSection::parse(&pmt_bytes).unwrap();
    d.add_service(&pmt).unwrap();
    d.set_requery_interval(Duration::from_secs(1));
    d.pump(Duration::from_millis(10)).unwrap();
    let ca_pmt_writes = |d: &Driver<MockCaDevice>| {
        d.device()
            .ops
            .iter()
            .filter(|op| matches!(op, DeviceOp::Write(w) if w.windows(3).any(|x| x == [0x9F, 0x80, 0x32])))
            .count()
    };
    let before = ca_pmt_writes(&d);
    for _ in 0..8 {
        clock.advance(Duration::from_millis(500));
        d.device_mut().inbound.push_back(sb());
        d.pump(Duration::from_millis(10)).unwrap();
    }
    assert!(
        ca_pmt_writes(&d) > before,
        "4 s passed with a 1 s requery interval but no re-query was sent"
    );
}

#[test]
fn pending_notifications_are_bounded_and_the_overflow_counted() {
    let mut d = Driver::new(MockCaDevice::new([]), DRIVER, Arc::new(|| None));
    d.pump(Duration::from_millis(1)).unwrap();
    d.take_notifications();

    d.device_mut().slot.module_present = false;
    d.pump(Duration::from_millis(1)).unwrap();

    let overflow = 16;
    for _ in 0..(MAX_PENDING_NOTIFICATIONS + overflow) {
        d.device_mut().inbound.push_back(vec![0xFF, 0x00]);
        d.pump(Duration::from_millis(1)).unwrap();
    }

    let notes = d.take_notifications();
    assert_eq!(
        notes.len(),
        MAX_PENDING_NOTIFICATIONS,
        "the pending queue must stay at its cap under a notification flood"
    );
    assert_eq!(
        d.notifications_dropped(),
        (overflow + 1) as u64,
        "the CAM-removed notification and the oldest errors are the ones discarded"
    );
    assert!(
        notes
            .iter()
            .all(|n| matches!(n, Notification::Error { .. })),
        "the discarded entries must be the oldest ones, not the newest"
    );
}

#[test]
fn read_buffer_covers_the_largest_legal_device_frame() {
    struct BufferProbe(Option<usize>);

    impl CaDevice for BufferProbe {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.0 = Some(buf.len());
            Ok(0)
        }
        fn write(&mut self, _buf: &[u8]) -> io::Result<()> {
            Ok(())
        }
        fn reset(&mut self) -> io::Result<()> {
            Ok(())
        }
        fn slot_info(&mut self) -> io::Result<SlotInfo> {
            Ok(SlotInfo {
                num: 0,
                module_ready: true,
                module_present: true,
            })
        }
        fn poll(&mut self, _timeout: Duration) -> io::Result<bool> {
            Ok(true)
        }
    }

    let mut d = Driver::new(BufferProbe(None), DRIVER, Arc::new(|| None));
    d.pump(Duration::from_millis(1))
        .expect("a readable device with no frame is not an error");
    assert_eq!(
        d.device().0,
        Some(MAX_CA_FRAME),
        "the read buffer must cover the largest legal device frame"
    );
}

#[test]
fn a_legal_oversized_tpdu_is_read_without_an_io_error() {
    const DATA_LEN: usize = 5000;

    struct OversizedFrameDevice(Option<Vec<u8>>);

    impl CaDevice for OversizedFrameDevice {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let Some(frame) = self.0.take() else {
                return Ok(0);
            };
            if frame.len() > buf.len() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "TPDU larger than the read buffer; dropped, not truncated",
                ));
            }
            let n = frame.len();
            buf[..n].copy_from_slice(&frame);
            Ok(n)
        }
        fn write(&mut self, _buf: &[u8]) -> io::Result<()> {
            Ok(())
        }
        fn reset(&mut self) -> io::Result<()> {
            Ok(())
        }
        fn slot_info(&mut self) -> io::Result<SlotInfo> {
            Ok(SlotInfo {
                num: 0,
                module_ready: true,
                module_present: true,
            })
        }
        fn poll(&mut self, _timeout: Duration) -> io::Result<bool> {
            Ok(self.0.is_some())
        }
    }

    let mut frame = vec![tags::DATA_LAST];
    let mut length = [0u8; 4];
    let coded =
        dvb_ci::length::encode_into(1 + DATA_LEN, &mut length).expect("a legal EN 50221 length");
    frame.extend_from_slice(&length[..coded]);
    frame.push(0x01);
    frame.extend(std::iter::repeat_n(0xAB, DATA_LEN));

    let mut d = Driver::new(OversizedFrameDevice(Some(frame)), DRIVER, Arc::new(|| None));
    assert!(
        d.pump(Duration::from_millis(1)).is_ok(),
        "a legal {DATA_LEN}-byte TPDU must not fail the read"
    );
    assert!(
        d.device().0.is_none(),
        "the frame must have been taken off the device, not refused"
    );
}

#[test]
fn descramble_writes_the_ok_descrambling_ca_pmt() {
    let mut d = driver_with_sessions();
    d.take_notifications();
    let pmt_bytes = build_ca_pmt_fixture(1546);
    let pmt = PmtSection::parse(&pmt_bytes).unwrap();

    d.descramble(&pmt_bytes).unwrap();
    d.device_mut().inbound.push_back(sb());
    d.pump(Duration::from_millis(10)).unwrap();

    assert_apdu_on_session(
        &d,
        CA_SESSION,
        &ca_pmt_for(&pmt, CaPmtListManagement::Only, CaPmtCmdId::OkDescrambling),
    );
}

#[test]
fn descramble_programs_writes_the_ca_pmt_list() {
    let mut d = driver_with_sessions();
    d.take_notifications();
    let pmt_bytes = build_ca_pmt_fixture(1546);
    let pmt = PmtSection::parse(&pmt_bytes).unwrap();

    d.descramble_programs(&[&pmt_bytes]).unwrap();
    d.device_mut().inbound.push_back(sb());
    d.pump(Duration::from_millis(10)).unwrap();

    assert_apdu_on_session(
        &d,
        CA_SESSION,
        &ca_pmt_for(&pmt, CaPmtListManagement::Only, CaPmtCmdId::OkDescrambling),
    );
}

#[test]
fn add_program_writes_the_add_ca_pmt() {
    let mut d = driver_with_sessions();
    d.take_notifications();
    let pmt_bytes = build_ca_pmt_fixture(1546);
    let pmt = PmtSection::parse(&pmt_bytes).unwrap();

    d.add_program(&pmt_bytes).unwrap();
    d.device_mut().inbound.push_back(sb());
    d.pump(Duration::from_millis(10)).unwrap();

    assert_apdu_on_session(
        &d,
        CA_SESSION,
        &ca_pmt_for(&pmt, CaPmtListManagement::Add, CaPmtCmdId::OkDescrambling),
    );
}

#[test]
fn ca_pids_lists_the_programme_and_es_ca_descriptor_pids() {
    let mut d = driver_with_sessions();
    let pmt_bytes = build_ca_pmt_fixture(1546);
    let pmt = PmtSection::parse(&pmt_bytes).unwrap();
    d.add_service(&pmt).unwrap();

    assert_eq!(
        d.ca_pids(),
        [Pid::from_const(0x0064), Pid::from_const(0x0065)]
    );
}

#[test]
fn enter_menu_and_mmi_cancel_write_their_apdus() {
    use dvb_ci::objects::application_info::EnterMenu;
    use dvb_ci::objects::mmi_high::{Answ, AnswId};

    let mut d = driver_with_sessions();
    d.take_notifications();

    d.enter_menu().unwrap();
    d.device_mut().inbound.push_back(sb());
    d.pump(Duration::from_millis(10)).unwrap();
    assert_apdu_on_session(&d, APP_INFO_SESSION, &ser(&EnterMenu::default()));

    d.mmi_cancel().unwrap();
    d.device_mut().inbound.push_back(sb());
    d.pump(Duration::from_millis(10)).unwrap();
    assert_apdu_on_session(
        &d,
        MMI_SESSION,
        &ser(&Answ {
            length_form: dvb_ci::length::LengthForm::Minimal,
            answ_id: AnswId::Cancel,
            text_chars: &[],
        }),
    );
}

#[test]
fn next_timer_is_none_until_a_write_arms_the_poll_cadence() {
    let mut d = Driver::new(MockCaDevice::new([]), DRIVER, Arc::new(|| None));
    assert_eq!(d.next_timer(), None);
    d.init().unwrap();
    assert_eq!(
        d.next_timer(),
        Some(crate::test_support::DEFAULT_REPLY_TIMEOUT),
        "the outstanding Create_T_C arms the reply timer"
    );
    assert!(d.next_timer().is_some_and(|d| d > Duration::ZERO));
}

#[test]
fn the_settle_deadline_flushes_writes_at_the_exact_instant() {
    let clock = TestClock::new();
    let mut d = settling_driver(&clock);
    d.init().unwrap();

    clock.advance(SETTLE - Duration::from_nanos(1));
    d.pump(Duration::from_millis(10)).unwrap();
    assert_eq!(
        create_tc_writes(&d),
        0,
        "1ns before the deadline the slot is still settling"
    );

    clock.advance(Duration::from_nanos(1));
    d.pump(Duration::from_millis(10)).unwrap();
    assert_eq!(
        create_tc_writes(&d),
        1,
        "at the deadline the deferred write flushes"
    );
}

#[test]
fn an_einval_at_the_grace_deadline_is_reported() {
    let clock = TestClock::new();
    let mut d = not_running_driver(&clock, 1);
    d.init().unwrap();
    clock.advance(SETTLE + SLOT_READY_GRACE);
    let err = d
        .pump(Duration::from_millis(10))
        .expect_err("at the deadline the refusal must be reported");
    assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
}

#[test]
fn an_einval_retry_waits_slot_retry_before_the_next_attempt() {
    let clock = TestClock::new();
    let mut d = not_running_driver(&clock, u32::MAX);
    d.init().unwrap();
    clock.advance(SETTLE + Duration::from_millis(100));
    d.pump(Duration::from_millis(10)).unwrap();
    assert_eq!(d.device().refused, 1);

    clock.advance(Duration::from_millis(100));
    d.pump(Duration::from_millis(10)).unwrap();
    assert_eq!(d.device().refused, 1, "the retry waits for SLOT_RETRY");

    clock.advance(Duration::from_millis(200));
    d.pump(Duration::from_millis(10)).unwrap();
    assert_eq!(d.device().refused, 2, "the retry fires after SLOT_RETRY");
}

#[test]
fn a_readiness_edge_with_no_bytes_is_not_a_frame() {
    let mut d = Driver::new(
        ReadBreaksDevice(MockCaDevice::new([])),
        DRIVER,
        Arc::new(|| None),
    );
    d.init().unwrap();
    assert!(
        !d.pump(Duration::from_millis(10)).unwrap(),
        "a zero-byte read is not a processed frame"
    );
}

#[test]
fn an_old_refusal_in_a_full_queue_is_not_reported_for_a_healthy_send() {
    let mut d = driver_with_sessions();
    for _ in 0..MAX_PENDING_NOTIFICATIONS + 5 {
        d.push_notification(Notification::CamReady);
    }
    d.push_notification(Notification::Error {
        detail: "an earlier failure".to_string(),
    });
    assert_eq!(d.notifications.len(), MAX_PENDING_NOTIFICATIONS);
    assert!(d.notifications_dropped() > 0);

    let pmt_bytes = build_ca_pmt_fixture(1546);
    let pmt = PmtSection::parse(&pmt_bytes).unwrap();
    d.add_service(&pmt)
        .expect("a healthy send must not inherit an older refusal");
}

#[test]
fn a_refusal_produced_by_this_call_is_reported() {
    let mut d = Driver::new(MockCaDevice::new([]), DRIVER, Arc::new(|| None));
    d.init().unwrap();
    let pmt_bytes = build_ca_pmt_fixture(1546);
    let pmt = PmtSection::parse(&pmt_bytes).unwrap();
    let err = d
        .add_service(&pmt)
        .expect_err("no open CA session means the ca_pmt was not handed over");
    assert!(
        matches!(err, CaError::NotSent { .. }),
        "expected CaError::NotSent, got {err:?}"
    );
}

#[test]
fn infer_card_follows_the_ca_info_edges() {
    let mut d = Driver::new(MockCaDevice::new([]), DRIVER, Arc::new(|| None));
    assert!(d.infer_card(&ca_info(&[])).is_empty());
    assert_eq!(
        d.infer_card(&ca_info(&[0x0500])),
        vec![Notification::HotPlug(HotPlug::CardInserted)]
    );
    assert!(
        d.infer_card(&ca_info(&[0x0500])).is_empty(),
        "the same CAID set repeated is not an edge"
    );
    assert_eq!(
        d.infer_card(&ca_info(&[0x0500, 0x0B00])),
        vec![Notification::HotPlug(HotPlug::CardChanged)]
    );
    assert_eq!(
        d.infer_card(&ca_info(&[])),
        vec![Notification::HotPlug(HotPlug::CardRemoved)]
    );
}

#[test]
fn infer_card_follows_the_descrambling_reply_edges() {
    let mut d = Driver::new(MockCaDevice::new([]), DRIVER, Arc::new(|| None));
    assert!(d.infer_card(&ca_pmt_reply(false)).is_empty());
    assert_eq!(
        d.infer_card(&ca_pmt_reply(true)),
        vec![Notification::HotPlug(HotPlug::CardInserted)]
    );
    assert!(
        d.infer_card(&ca_pmt_reply(true)).is_empty(),
        "the same state repeated is not an edge"
    );
    assert_eq!(
        d.infer_card(&ca_pmt_reply(false)),
        vec![Notification::HotPlug(HotPlug::CardRemoved)]
    );
}

#[test]
fn en50221_host_constructor_pins_device_values() {
    let bounds = DriverBounds::en50221_host();
    assert_eq!(bounds.stack, StackBounds::en50221_host());
    assert_eq!(bounds.max_pending_notifications, 1024);
    assert_eq!(bounds.slot_ready_grace, Duration::from_secs(12));
    assert_eq!(bounds.slot_retry, Duration::from_millis(250));
}
