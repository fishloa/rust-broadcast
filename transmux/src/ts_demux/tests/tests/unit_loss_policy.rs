#[test]
fn drop_policy_treats_a_damaged_unit_the_same_before_and_after_the_pmt() {
    let outcome = |arrival| {
        let events = capture(arrival, UnitLossPolicy::Drop, |i, _| {
            i != SECOND_PACKET_OF_FIRST_FRAME
        });
        (
            samples(&events),
            flagged(&events),
            reports(&events, DamageKind::MediaUnitDropped),
            reports(&events, DamageKind::MediaUnitDamaged),
        )
    };
    let live = outcome(Arrival::AfterPmt);
    assert_eq!(outcome(Arrival::BeforePmt), live);
    let clean = capture(Arrival::AfterPmt, UnitLossPolicy::Drop, |_, _| true);
    assert!(live.0 < samples(&clean), "the damaged unit is dropped");
    assert_eq!(live.1, 0);
    assert!(live.2 >= 1, "the drop is reported");
    assert_eq!(live.3, 0);
}

#[test]
fn deliver_flagged_delivers_a_damaged_unit_the_same_before_and_after_the_pmt() {
    let outcome = |arrival| {
        let events = capture(arrival, UnitLossPolicy::DeliverFlagged, |i, _| {
            i != SECOND_PACKET_OF_FIRST_FRAME
        });
        (
            samples(&events),
            flagged(&events),
            reports(&events, DamageKind::MediaUnitDropped),
            reports(&events, DamageKind::MediaUnitDamaged),
        )
    };
    let live = outcome(Arrival::AfterPmt);
    assert_eq!(outcome(Arrival::BeforePmt), live);
    assert!(live.1 >= 1, "a delivered damaged unit is flagged: {live:?}");
    assert!(live.3 >= 1, "and reported as damaged: {live:?}");
    let dropped = capture(Arrival::AfterPmt, UnitLossPolicy::Drop, |i, _| {
        i != SECOND_PACKET_OF_FIRST_FRAME
    });
    assert!(
        live.0 > samples(&dropped),
        "more frames survive than under Drop: {live:?}"
    );
}

#[test]
fn an_intact_unit_is_never_flagged_under_either_policy() {
    for policy in [UnitLossPolicy::Drop, UnitLossPolicy::DeliverFlagged] {
        for arrival in ARRIVALS {
            let events = capture(arrival, policy, |_, _| true);
            assert!(samples(&events) >= 1);
            assert_eq!(flagged(&events), 0, "{policy} {arrival:?}");
            assert_eq!(reports(&events, DamageKind::MediaUnitDamaged), 0);
            assert_eq!(reports(&events, DamageKind::MediaUnitDropped), 0);
        }
    }
}

fn never_intact(events: &[DemuxEvent]) -> Vec<(u16, Option<u8>, u64)> {
    events
        .iter()
        .filter_map(|event| match event {
            DemuxEvent::InputDegraded {
                kind:
                    InputDegradation::StreamNeverIntact {
                        stream_type,
                        units_dropped,
                    },
                provenance,
                ..
            } => Some((
                provenance.pid.map_or(0, |pid| pid.value()),
                *stream_type,
                *units_dropped,
            )),
            _ => None,
        })
        .collect()
}

const EVERY_FIFTH_PACKET: usize = 5;

#[test]
fn a_stream_whose_every_unit_is_damaged_is_reported_once_at_the_end() {
    for arrival in ARRIVALS {
        let events = capture(arrival, UnitLossPolicy::Drop, |i, _| {
            i % EVERY_FIFTH_PACKET != 1
        });
        assert_eq!(samples(&events), 0, "{arrival:?}");
        assert_eq!(
            never_intact(&events),
            vec![(
                AUDIO_PID_UNDER_TEST.value(),
                Some(STREAM_TYPE_MPEG2_AUDIO),
                PES_PER_CAPTURE as u64
            )],
            "{arrival:?}"
        );
    }
}

#[test]
fn a_stream_that_later_configures_is_not_reported() {
    for arrival in ARRIVALS {
        let events = capture(arrival, UnitLossPolicy::Drop, |i, _| {
            i != SECOND_PACKET_OF_FIRST_FRAME
        });
        assert!(samples(&events) > 0, "{arrival:?}");
        assert_eq!(never_intact(&events), vec![], "{arrival:?}");
    }
}

#[test]
fn delivering_damaged_units_reports_no_stream_as_never_intact() {
    let events = capture(Arrival::AfterPmt, UnitLossPolicy::DeliverFlagged, |i, _| {
        i % EVERY_FIFTH_PACKET != 1
    });
    assert_eq!(never_intact(&events), vec![]);
}

#[test]
fn a_stream_dropped_by_the_pmt_is_reported_when_it_goes() {
    let mut demux = StreamingTsDemux::new(test_limits());
    let mut ts = pat_version(0, &[(1, FIRST_PROGRAMME_PMT)]);
    ts.extend(pmt_version(FIRST_PROGRAMME_PMT, 1, 0, AUDIO_PID_UNDER_TEST));
    let run = audio_run(AUDIO_PID_UNDER_TEST, 0, 0);
    for (i, packet) in run.chunks_exact(TS_PACKET_SIZE).enumerate() {
        if i % EVERY_FIFTH_PACKET != 1 {
            ts.extend_from_slice(packet);
        }
    }
    demux.feed(&padded(ts)).expect("first programme");
    let before: Vec<DemuxEvent> = std::iter::from_fn(|| demux.poll_event()).collect();
    assert_eq!(
        never_intact(&before),
        vec![],
        "nothing before the PMT drops it"
    );
    let mut ts = pat_version(1, &[(2, SECOND_PROGRAMME_PMT)]);
    ts.extend(pmt_version(SECOND_PROGRAMME_PMT, 2, 1, FIRST_PROGRAMME_PMT));
    demux.feed(&padded(ts)).expect("second programme");
    let after: Vec<DemuxEvent> = std::iter::from_fn(|| demux.poll_event()).collect();
    let reports = never_intact(&after);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].0, AUDIO_PID_UNDER_TEST.value());
    assert!(reports[0].2 >= 1);
}

#[test]
fn scrambled_packets_are_reported_and_dropped_under_either_policy_and_arrival() {
    const SCRAMBLED_FRAME_PACKETS: usize = 4;
    for policy in [UnitLossPolicy::Drop, UnitLossPolicy::DeliverFlagged] {
        for arrival in ARRIVALS {
            let events = capture(arrival, policy, |i, packet| {
                if i < SCRAMBLED_FRAME_PACKETS {
                    packet[3] |= 0x80;
                }
                true
            });
            let scrambled = events
                .iter()
                .filter(|e| {
                    matches!(
                        e,
                        DemuxEvent::InputDegraded {
                            kind: InputDegradation::Scrambled,
                            ..
                        }
                    )
                })
                .count();
            assert!(scrambled >= 1, "{policy} {arrival:?}: reported");
            let clean = capture(arrival, policy, |_, _| true);
            assert!(
                samples(&events) < samples(&clean),
                "{policy} {arrival:?}: dropped"
            );
            assert_eq!(flagged(&events), 0, "{policy} {arrival:?}");
        }
    }
}
