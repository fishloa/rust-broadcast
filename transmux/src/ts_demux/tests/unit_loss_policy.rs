use super::super::*;
use super::*;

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
fn deliver_flagged_delivers_a_tail_lost_unit_flagged_and_drop_drops_it() {
    // The unit a damaged-unit policy can still deliver is the one the
    // reassembler hands out with its damage known: an unbounded PES
    // (`PES_packet_length` 0) closed by a gap'd `payload_unit_start` after a
    // full payload packet, whose tail probably went missing. A continuity gap
    // on a continuation packet drops the unit inside the assembler under
    // either policy, so it is never delivered.
    let au1 = long_data_au();
    let au2 = long_data_au_alt();
    let pes1 = unbounded_pes(ES_STREAM_ID_PRIVATE_DATA, &au1);
    let pes2 = unbounded_pes(ES_STREAM_ID_PRIVATE_DATA, &au2);
    let pkt1 = pes_packets(ES_PID_UNDER_TEST, 0, &pes1);
    assert!(
        pkt1.len() > TS_PACKET_SIZE,
        "unit 1 spans more than one packet"
    );
    let pkt2 = pes_packets(ES_PID_UNDER_TEST, 2, &pes2);
    let mut ts = Vec::new();
    ts.extend_from_slice(&psi_section_packets(
        PAT_PID_UNDER_TEST,
        0,
        TABLE_ID_PAT,
        &pat_body(),
    ));
    ts.extend_from_slice(&psi_section_packets(
        PMT_PID_UNDER_TEST,
        0,
        TABLE_ID_PMT,
        &pmt_body(ES_PID_UNDER_TEST, STREAM_TYPE_PES_PRIVATE),
    ));
    ts.extend_from_slice(&pkt1[..TS_PACKET_SIZE]);
    ts.extend_from_slice(&pkt2);
    let run = |policy| {
        let mut demux = StreamingTsDemux::new(test_limits().with_damaged_units(policy));
        demux.feed(&padded(ts.clone())).expect("valid timing");
        demux.finish().expect("valid timing");
        let events: Vec<DemuxEvent> = std::iter::from_fn(|| demux.poll_event()).collect();
        (
            samples(&events),
            flagged(&events),
            reports(&events, DamageKind::MediaUnitDropped),
            reports(&events, DamageKind::MediaUnitDamaged),
        )
    };
    let live = run(UnitLossPolicy::DeliverFlagged);
    assert_eq!(live.1, 1, "the delivered damaged unit is flagged: {live:?}");
    assert!(live.3 >= 1, "and reported as damaged: {live:?}");
    let dropped = run(UnitLossPolicy::Drop);
    assert_eq!(
        dropped.0, 1,
        "only the intact unit is delivered: {dropped:?}"
    );
    assert!(
        live.0 > dropped.0,
        "more units survive under DeliverFlagged: {live:?}"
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
    // One packet lost from the first PES only: its bounded unit never reaches
    // its stated `PES_packet_length` and is dropped (under either policy);
    // the later PES arrive whole, so the stream yields samples and is not
    // reported as never intact.
    let events = capture(Arrival::AfterPmt, UnitLossPolicy::DeliverFlagged, |i, _| {
        i != SECOND_PACKET_OF_FIRST_FRAME
    });
    assert!(samples(&events) > 0, "the later whole PES are delivered");
    assert_eq!(never_intact(&events), vec![]);
}
#[test]
fn a_stream_dropped_by_the_pmt_is_reported_when_it_goes() {
    let mut demux = StreamingTsDemux::new(test_limits());
    let mut ts = pat_version(0, &[(1, FIRST_PROGRAMME_PMT)]);
    ts.extend(pmt_version(FIRST_PROGRAMME_PMT, 1, 0, AUDIO_PID_UNDER_TEST));
    let mut cc = 0u8;
    let mut i = 0usize;
    for unit in 0..PES_PER_CAPTURE {
        for packet in audio_frame_packets(unit * FRAMES_PER_PES, &mut cc) {
            if i % EVERY_FIFTH_PACKET != 1 {
                ts.extend_from_slice(&packet);
            }
            i += 1;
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
