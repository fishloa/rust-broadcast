fn probing_stream(codec: Codec) -> (StreamingTsDemux, Pid) {
    let mut demux = StreamingTsDemux::new(test_limits());
    let pid = Pid::from_const(0x0500);
    demux
        .register_new_es(pid, codec, Vec::new())
        .expect("register");
    (demux, pid)
}

#[test]
fn probe_backlog_abandons_only_one_byte_past_the_cap() {
    let data = alloc::vec![0x11u8; 100];
    let cost = held_cost(&bytes::Bytes::copy_from_slice(&data));
    let mut demux = probing_stream(Codec::Eac3).0;
    let pid = Pid::from_const(0x0500);
    {
        let stream = demux.streams.get_mut(&pid).expect("stream");
        stream.backlog_bytes = MAX_PROBE_BACKLOG_BYTES - cost;
        let mut events = VecDeque::new();
        advance_track(
            stream,
            pid,
            &bytes::Bytes::copy_from_slice(&data),
            0,
            0,
            DtsSource::Interpolated,
            &mut events,
        )
        .expect("at cap");
        assert!(
            matches!(stream.track, Some(TrackState::Probing { .. })),
            "exactly at the cap stays probing"
        );
        stream.backlog_bytes = MAX_PROBE_BACKLOG_BYTES - cost + 1;
        let mut events = VecDeque::new();
        advance_track(
            stream,
            pid,
            &bytes::Bytes::copy_from_slice(&data),
            0,
            0,
            DtsSource::Interpolated,
            &mut events,
        )
        .expect("over cap");
        assert!(
            matches!(stream.track, Some(TrackState::Abandoned)),
            "one byte over abandons"
        );
    }

    let mut demux = probing_stream(Codec::H264).0;
    let pid = Pid::from_const(0x0500);
    let stream = demux.streams.get_mut(&pid).expect("stream");
    stream.track = Some(TrackState::Parked(Box::new(ParkedTrack {
        config: CodecConfig::Data {
            identity: DataIdentity::Ts {
                stream_type: 0x7F,
                descriptors: Vec::new(),
                carriage: crate::pipeline::DataCarriage::Pes,
            },
        },
        timescale: VIDEO_TIMESCALE,
        kind: LiveKind::Data {
            pending: None,
            last_duration: 0,
        },
        backlog: Vec::new(),
    })));
    stream.backlog_bytes = MAX_PROBE_BACKLOG_BYTES - cost;
    let mut events = VecDeque::new();
    advance_track(
        stream,
        pid,
        &bytes::Bytes::copy_from_slice(&data),
        0,
        0,
        DtsSource::Interpolated,
        &mut events,
    )
    .expect("parked at cap");
    assert!(
        !matches!(stream.track, Some(TrackState::Abandoned)),
        "a parked backlog exactly at the cap is not abandoned"
    );
}

#[test]
fn the_eac3_probe_walk_gate_and_tail_cap_are_boundaries() {
    let mut demux = probing_stream(Codec::Eac3).0;
    let pid = Pid::from_const(0x0500);
    {
        let stream = demux.streams.get_mut(&pid).expect("stream");
        stream.probe_walks = EAC3_PROBE_FULL_WALKS;
        stream.probe_walked_len = EAC3_PROBE_TAIL_MAX;
        stream.probe_tail = alloc::vec![0x0Bu8; EAC3_PROBE_TAIL_MAX - 4];
        let latest = alloc::vec![0x11u8; 4];
        let mut events = VecDeque::new();
        advance_track(
            stream,
            pid,
            &bytes::Bytes::copy_from_slice(&latest),
            0,
            0,
            DtsSource::Interpolated,
            &mut events,
        )
        .expect("exact cap");
        assert_eq!(
            stream.probe_tail.len(),
            EAC3_PROBE_TAIL_MAX,
            "exactly at the tail cap is kept"
        );
    }

    let mut demux = probing_stream(Codec::Eac3).0;
    let pid = Pid::from_const(0x0500);
    {
        let stream = demux.streams.get_mut(&pid).expect("stream");
        stream.probe_walks = EAC3_PROBE_FULL_WALKS;
        stream.probe_walked_len = 8;
        stream.probe_tail = alloc::vec![0x0Bu8; 8];
        let latest = alloc::vec![0x11u8; 8];
        let mut events = VecDeque::new();
        advance_track(
            stream,
            pid,
            &bytes::Bytes::copy_from_slice(&latest),
            0,
            0,
            DtsSource::Interpolated,
            &mut events,
        )
        .expect("exact gate");
        assert_eq!(
            stream.probe_walks,
            EAC3_PROBE_FULL_WALKS + 1,
            "exactly at the growth threshold is not gated"
        );
    }

    let mut demux = probing_stream(Codec::Eac3).0;
    let pid = Pid::from_const(0x0500);
    {
        let stream = demux.streams.get_mut(&pid).expect("stream");
        stream.probe_walks = EAC3_PROBE_FULL_WALKS;
        stream.probe_walked_len = 1000;
        stream.probe_tail = alloc::vec![0x0Bu8; 100];
        let latest = alloc::vec![0x11u8; 100];
        let mut events = VecDeque::new();
        advance_track(
            stream,
            pid,
            &bytes::Bytes::copy_from_slice(&latest),
            0,
            0,
            DtsSource::Interpolated,
            &mut events,
        )
        .expect("gated");
        assert_eq!(
            stream.probe_walks, EAC3_PROBE_FULL_WALKS,
            "a small growth is appended without a re-walk"
        );
    }
}

#[test]
fn a_payload_with_no_held_eac3_tail_is_probed_once() {
    let mut demux = probing_stream(Codec::Eac3).0;
    let pid = Pid::from_const(0x0500);
    let stream = demux.streams.get_mut(&pid).expect("stream");
    assert!(stream.probe_tail.is_empty());
    let latest = alloc::vec![0x11u8; 64];
    let mut events = VecDeque::new();
    let before = sync_probes();
    advance_track(
        stream,
        pid,
        &bytes::Bytes::copy_from_slice(&latest),
        0,
        0,
        DtsSource::Interpolated,
        &mut events,
    )
    .expect("probe");
    assert_eq!(
        sync_probes() - before,
        1,
        "an empty held tail is not probed twice in one payload"
    );
}

#[test]
fn a_damaged_promotion_suppresses_only_an_afd_change() {
    let flag = |name: &str| {
        let mut c = crate::ir::DisplayChangeSet {
            initial: false,
            aspect_ratio: false,
            output_rect: false,
            default_display_rect: false,
            video_signal: false,
            overscan: false,
            afd: true,
            bar_data: false,
        };
        match name {
            "initial" => c.initial = true,
            "aspect_ratio" => c.aspect_ratio = true,
            "output_rect" => c.output_rect = true,
            "default_display_rect" => c.default_display_rect = true,
            "video_signal" => c.video_signal = true,
            "overscan" => c.overscan = true,
            "bar_data" => c.bar_data = true,
            "afd" => {}
            other => panic!("unknown flag {other}"),
        }
        c
    };
    let (sps, pps, _) = real_avc_parameter_sets();
    let idr = [0x65u8, 0x88, 0x84, 0x31];
    for name in [
        "afd",
        "initial",
        "aspect_ratio",
        "output_rect",
        "default_display_rect",
        "video_signal",
        "overscan",
        "bar_data",
    ] {
        let mut demux = StreamingTsDemux::new(test_limits());
        demux
            .feed(&avc_ts_over(
                &alloc::vec![annexb_au(&[&sps, &pps, &idr]); 2],
            ))
            .expect("feed");
        while demux.poll_event().is_some() {}
        let stream = demux.streams.get_mut(&ES_PID_UNDER_TEST).expect("stream");
        let Some(TrackState::Live(live)) = stream.track.as_mut() else {
            panic!("expected a live track");
        };
        live.damaged_promotion = true;
        live.display = Some((
            alloc::sync::Arc::new(crate::ir::DisplayInfo::new(None)),
            flag(name),
        ));
        let mut events = VecDeque::new();
        advance_track(
            stream,
            ES_PID_UNDER_TEST,
            &bytes::Bytes::from(annexb_au(&[&[0x65, 0x88, 0x84, 0x32]])),
            0,
            0,
            DtsSource::Interpolated,
            &mut events,
        )
        .expect("advance");
        advance_track(
            stream,
            ES_PID_UNDER_TEST,
            &bytes::Bytes::from(annexb_au(&[&[0x65, 0x88, 0x84, 0x33]])),
            3_600,
            3_600,
            DtsSource::Interpolated,
            &mut events,
        )
        .expect("advance");
        let emitted = events
            .iter()
            .filter(|e| matches!(e, DemuxEvent::DisplayChanged { .. }))
            .count();
        assert_eq!(
            emitted,
            usize::from(name != "afd"),
            "an AFD-only change is suppressed and AFD plus {name} is kept"
        );
    }
}

#[test]
fn a_stuck_head_is_stepped_over_but_a_probing_video_head_is_not() {
    let (mut demux, pid) = probing_stream(Codec::Aac);
    {
        let stream = demux.streams.get_mut(&pid).expect("stream");
        stream.probe_aus = 0;
        stream.payload_packets = (STUCK_HEAD_OWN_BYTES / TS_PACKET_SIZE) as u32 + 1;
    }
    demux.try_promote_ready().expect("promote");
    assert!(
        demux.skipped.contains(&pid),
        "a non-video head with no access unit is stepped over"
    );

    let (mut demux, pid) = probing_stream(Codec::H264);
    {
        let stream = demux.streams.get_mut(&pid).expect("stream");
        stream.probe_aus = 1;
        stream.payload_packets = (STUCK_HEAD_OWN_BYTES / TS_PACKET_SIZE) as u32 + 1;
        stream.declared_at_packet = 0;
    }
    demux.try_promote_ready().expect("promote");
    assert!(
        !demux.skipped.contains(&pid),
        "a video head that has produced an access unit is not stepped over"
    );

    let (mut demux, pid) = probing_stream(Codec::Aac);
    {
        let stream = demux.streams.get_mut(&pid).expect("stream");
        stream.probe_aus = 1;
        stream.payload_packets = 1;
        stream.declared_at_packet = 0;
    }
    demux.packet_index = demux.stuck_head_input_packets();
    demux.try_promote_ready().expect("promote");
    assert!(
        demux.skipped.contains(&pid),
        "a sparse non-video head is stepped over after the input bound"
    );
}

#[test]
fn the_stuck_head_window_follows_the_callers_step_over_bound() {
    const PACKETS: usize = 10;
    let demux = StreamingTsDemux::new(TsDemuxLimits {
        max_step_over_bytes: PACKETS * TS_PACKET_SIZE,
        ..test_limits()
    });
    assert_eq!(demux.stuck_head_input_packets(), PACKETS as u64);
}

#[test]
fn a_larger_backlog_does_not_lengthen_the_stuck_head_window() {
    let demux = StreamingTsDemux::new(TsDemuxLimits {
        max_probe_backlog_bytes: broadcast_core::units::UNIT_BYTES_4K,
        ..test_limits()
    });
    assert_eq!(
        demux.stuck_head_input_packets(),
        (STEP_OVER_HORIZON_BYTES / TS_PACKET_SIZE) as u64
    );
}

#[test]
fn release_silent_heads_does_not_release_a_parked_pid() {
    let (mut demux, pid) = probing_stream(Codec::H264);
    {
        let stream = demux.streams.get_mut(&pid).expect("stream");
        stream.payload_packets = 0;
        stream.track = Some(TrackState::Parked(Box::new(ParkedTrack {
            config: CodecConfig::Data {
                identity: DataIdentity::Ts {
                    stream_type: 0x7F,
                    descriptors: Vec::new(),
                    carriage: crate::pipeline::DataCarriage::Pes,
                },
            },
            timescale: VIDEO_TIMESCALE,
            kind: LiveKind::Data {
                pending: None,
                last_duration: 0,
            },
            backlog: Vec::new(),
        })));
    }
    demux.release_silent_heads().expect("release");
    let stream = demux.streams.get(&pid).expect("stream");
    assert!(!stream.unit_released, "only a Probing head is released");

    let (mut demux, pid) = probing_stream(Codec::H264);
    {
        let stream = demux.streams.get_mut(&pid).expect("stream");
        stream.payload_packets = 1;
    }
    demux.release_silent_heads().expect("release");
    let stream = demux.streams.get(&pid).expect("stream");
    assert!(
        !stream.unit_released,
        "a Probing head that sent payload is not silent"
    );
}

#[test]
fn a_strict_pmt_order_never_steps_over_a_stuck_head() {
    let mut demux = StreamingTsDemux::new(test_limits()).with_strict_pmt_order();
    let pid = Pid::from_const(0x0500);
    demux
        .register_new_es(pid, Codec::Aac, Vec::new())
        .expect("register");
    let stream = demux.streams.get_mut(&pid).expect("stream");
    stream.probe_aus = 0;
    stream.payload_packets = (STUCK_HEAD_OWN_BYTES / TS_PACKET_SIZE) as u32 + 1;
    demux.try_promote_ready().expect("promote");
    assert!(
        !demux.skipped.contains(&pid),
        "strict PMT order stops at the head instead of stepping over it"
    );
}

#[test]
fn unresolved_backlog_counts_only_unresolved_other_pids() {
    let behind = Pid::from_const(0x0701);
    let (mut demux, head) = probing_stream(Codec::H264);
    demux
        .register_new_es(behind, Codec::H264, Vec::new())
        .expect("behind");
    let stream = demux.streams.get_mut(&head).expect("head");
    stream.payload_packets = 0;
    let behind_stream = demux.streams.get_mut(&behind).expect("behind");
    behind_stream.backlog_bytes = SILENT_HEAD_PARKED_BYTES;
    demux.resolved.insert(behind);
    assert_eq!(
        demux
            .unresolved_backlog()
            .saturating_sub(demux.streams.get(&head).map_or(0, |s| s.backlog_bytes)),
        0,
        "a resolved PID's stale backlog is not collateral"
    );
}

#[test]
fn eac3_tail_resolution_ignores_non_eac3_probing_streams() {
    let frame = eac3_frame(0);
    let (mut demux, pid) = probing_stream(Codec::Aac);
    {
        let stream = demux.streams.get_mut(&pid).expect("stream");
        stream.probe_tail = frame.clone();
    }
    demux.resolve_eac3_probes_from_tail();
    let stream = demux.streams.get(&pid).expect("stream");
    assert_eq!(stream.probe_tail, frame, "a non-E-AC-3 tail is left");
    assert!(
        matches!(stream.track, Some(TrackState::Probing { .. })),
        "a non-E-AC-3 PID is never resolved as E-AC-3"
    );

    let (mut demux, pid) = probing_stream(Codec::Eac3);
    {
        let stream = demux.streams.get_mut(&pid).expect("stream");
        stream.probe_tail = frame.clone();
        stream.track = Some(TrackState::Parked(Box::new(ParkedTrack {
            config: CodecConfig::Data {
                identity: DataIdentity::Ts {
                    stream_type: 0x7F,
                    descriptors: Vec::new(),
                    carriage: crate::pipeline::DataCarriage::Pes,
                },
            },
            timescale: VIDEO_TIMESCALE,
            kind: LiveKind::Data {
                pending: None,
                last_duration: 0,
            },
            backlog: Vec::new(),
        })));
    }
    demux.resolve_eac3_probes_from_tail();
    let stream = demux.streams.get(&pid).expect("stream");
    assert!(
        matches!(stream.track, Some(TrackState::Parked(_))),
        "a resolved E-AC-3 track is neither re-probed nor dropped"
    );
}

// ── audit 22 round 2: cross-PES audio carry and hold-back ──────────────

#[test]
fn flushing_two_held_frames_advances_each_clock_by_its_own_duration() {
    let mut au = eac3_frame(0);
    au.extend_from_slice(&eac3_frame(1));
    let mut anchor = AudioAnchor {
        seed: Some(AudioAnchorSeed {
            next_dts: 1_000,
            next_pts: 2_000,
            anchor_dts_uw: 90_000,
            anchor_pts_uw: 90_000,
            ticks_since_anchor: 0,
        }),
        duration_scale: 0,
        carry: au,
        hold_final_au: true,
        carry_provenance: None,
    };
    let mut events = VecDeque::new();
    flush_audio_carry(&AudioKind::Eac3, &mut anchor, TrackId::new(1), &mut events)
        .expect("flush");
    let dts: Vec<i64> = events
        .iter()
        .filter_map(|e| match e {
            DemuxEvent::Sample { sample, .. } => sample.timing.and_then(|t| t.dts()),
            _ => None,
        })
        .collect();
    let pts: Vec<i64> = events
        .iter()
        .filter_map(|e| match e {
            DemuxEvent::Sample { sample, .. } => sample.timing.and_then(|t| t.pts()),
            _ => None,
        })
        .collect();
    assert_eq!(dts, alloc::vec![1_000, 2_536], "the second frame is +1 536");
    assert_eq!(pts, alloc::vec![2_000, 3_536], "pts advances in step");
    let seed = anchor.seed.expect("seed");
    assert_eq!(seed.next_dts, 4_072);
}

#[test]
fn a_reanchor_emits_each_carried_frame_at_the_old_cursor() {
    let mut carry = Vec::new();
    for n in 0..3 {
        carry.extend_from_slice(&eac3_frame(n));
    }
    let mut anchor = AudioAnchor {
        seed: Some(AudioAnchorSeed {
            next_dts: 1_000,
            next_pts: 2_000,
            anchor_dts_uw: 0,
            anchor_pts_uw: 0,
            ticks_since_anchor: 0,
        }),
        duration_scale: 0,
        carry,
        hold_final_au: true,
        carry_provenance: None,
    };
    let mut events = VecDeque::new();
    emit_audio_au(
        &AudioKind::Eac3,
        timescale(48_000),
        &mut anchor,
        &bytes::Bytes::copy_from_slice(&eac3_frame(9)),
        90_000,
        90_000,
        TrackId::new(1),
        EventProvenance::default(),
        &mut events,
    )
    .expect("emit");
    let dts: Vec<i64> = events
        .iter()
        .filter_map(|e| match e {
            DemuxEvent::Sample { sample, .. } => sample.timing.and_then(|t| t.dts()),
            _ => None,
        })
        .collect();
    let pts: Vec<i64> = events
        .iter()
        .filter_map(|e| match e {
            DemuxEvent::Sample { sample, .. } => sample.timing.and_then(|t| t.pts()),
            _ => None,
        })
        .collect();
    assert_eq!(
        &dts[..3],
        &[1_000, 2_536, 4_072],
        "three held frames at +0, +d, +2d"
    );
    assert_eq!(
        &pts[..3],
        &[2_000, 3_536, 5_072],
        "the pts cursor advances with the dts cursor"
    );
}

#[test]
fn a_zero_length_audio_payload_is_not_rewalked() {
    let mut anchor = AudioAnchor {
        seed: Some(AudioAnchorSeed {
            next_dts: 0,
            next_pts: 0,
            anchor_dts_uw: 0,
            anchor_pts_uw: 0,
            ticks_since_anchor: 0,
        }),
        duration_scale: 0,
        carry: Vec::new(),
        hold_final_au: false,
        carry_provenance: None,
    };
    let mut events = VecDeque::new();
    emit_audio_au(
        &AudioKind::Eac3,
        timescale(48_000),
        &mut anchor,
        &bytes::Bytes::copy_from_slice(&[]),
        0,
        0,
        TrackId::new(1),
        EventProvenance::default(),
        &mut events,
    )
    .expect("empty payload");
    assert!(events.is_empty());
}

#[test]
fn an_invalid_header_completed_exactly_at_the_payload_end_is_not_mid_frame() {
    let ts = single_es_pes_ts(
        STREAM_TYPE_AAC_ADTS,
        &[adts_frame(0), adts_frame(1), adts_frame(2)],
    );
    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&ts).expect("feed");
    while demux.poll_event().is_some() {}
    let stream = demux.streams.get_mut(&ES_PID_UNDER_TEST).expect("stream");
    {
        let Some(TrackState::Live(live)) = stream.track.as_mut() else {
            panic!("expected a live AAC track");
        };
        let LiveKind::Audio {
            anchor,
            kind: AudioKind::Aac,
            ..
        } = &mut live.kind
        else {
            panic!("expected AAC audio");
        };
        anchor.carry = alloc::vec![0xFF, 0xF0];
    }
    let live = match stream.track.as_ref() {
        Some(TrackState::Live(live)) => live,
        _ => panic!("expected Live"),
    };

    // The payload completes the 7-byte header exactly (`need == 5`), and
    // the completed header is invalid (`sampling_frequency_index` 13 is
    // reserved): the five bytes are not mid-frame.
    let invalid = [0x74u8, 0x00, 0x00, 0x00, 0x00];
    assert_eq!(invalid.len(), ADTS_HEADER_SIZE - 2);
    assert_eq!(
        carried_frame_remainder(live, &invalid),
        0,
        "an invalid completed header does not skip the payload"
    );

    let frame = adts_frame(0);
    assert_eq!(
        carried_frame_remainder(live, &frame[2..]),
        frame.len() - 2,
        "a valid completed header skips exactly the bytes it completes"
    );
}

#[test]
fn an_audio_reanchor_fires_only_past_the_discontinuity_threshold() {
    let rate = timescale(48_000);
    assert_eq!(
        audio_discontinuity_threshold_90k(rate),
        1_800,
        "20 ms at 90 kHz"
    );
    for (offset, expected) in [(1_800i128, false), (1_801, true)] {
        let mut anchor = AudioAnchor {
            seed: Some(AudioAnchorSeed {
                next_dts: 1_000,
                next_pts: 2_000,
                anchor_dts_uw: 0,
                anchor_pts_uw: 0,
                ticks_since_anchor: 0,
            }),
            duration_scale: 0,
            carry: Vec::new(),
            hold_final_au: false,
            carry_provenance: None,
        };
        let mut events = VecDeque::new();
        emit_audio_au(
            &AudioKind::Eac3,
            rate,
            &mut anchor,
            &bytes::Bytes::copy_from_slice(&eac3_frame(0)),
            offset,
            offset,
            TrackId::new(1),
            EventProvenance::default(),
            &mut events,
        )
        .expect("emit");
        let reanchored = events.iter().any(|e| {
            matches!(
                e,
                DemuxEvent::Discontinuity {
                    kind: DiscontinuityKind::TimelineReanchored { .. },
                    ..
                }
            )
        });
        assert_eq!(
            reanchored, expected,
            "a {offset}-tick offset re-anchors: {expected}"
        );
    }
}

#[test]
fn duration_scaling_applies_only_above_unity() {
    let plan = || {
        Some(AudioPlan {
            frames: alloc::vec![PlannedFrame {
                data: None,
                duration: 1_536,
                from_carry: false,
                start: 0,
                end: 7,
            }],
            tail: &[],
            commences: false,
            carry_ok: true,
        })
    };
    let mut doubled = plan();
    scale_plan_durations(&mut doubled, 2);
    assert_eq!(
        doubled.as_ref().expect("plan").frames[0].duration,
        3_072,
        "44.1 kHz output over a 22.05 kHz core"
    );
    let mut unchanged = plan();
    scale_plan_durations(&mut unchanged, 1);
    assert_eq!(
        unchanged.as_ref().expect("plan").frames[0].duration,
        1_536,
        "scaling by 1 is the identity"
    );
    let mut absent = None;
    scale_plan_durations(&mut absent, 2);
    assert!(absent.is_none());
}

// ── audit 22 round 2: PMT section numbers and resync-loss placement ────

fn psi_section_packets_section_numbers(
    pid: Pid,
    cc0: u8,
    table_id: u8,
    section_number: u8,
    last_section_number: u8,
    body: &[u8],
) -> Vec<u8> {
    let mut section = Vec::new();
    let section_length = (SECTION_BODY_PREFIX_LEN + body.len() + CRC32_LEN) as u16;
    section.push(table_id);
    section.push(0xB0 | (section_length >> 8) as u8);
    section.push(section_length as u8);
    section.extend_from_slice(&1u16.to_be_bytes());
    section.push(0xC1);
    section.push(section_number);
    section.push(last_section_number);
    section.extend_from_slice(body);
    let crc = broadcast_common::crc32_mpeg2::compute(&section);
    section.extend_from_slice(&crc.to_be_bytes());
    let mut packetised = alloc::vec![0x00];
    packetised.extend_from_slice(&section);
    pes_packets(pid, cc0, &packetised)
}

fn avc_ts_with_pmt_sections(section: u8, last: u8) -> Vec<u8> {
    let (sps, pps, _) = real_avc_parameter_sets();
    let idr = [0x65u8, 0x88, 0x84, 0x21];
    let au = annexb_au(&[&sps, &pps, &idr]);
    let mut input = Vec::new();
    for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
        input.extend_from_slice(&null_packet());
    }
    input.extend_from_slice(&psi_section_packets(
        PAT_PID_UNDER_TEST,
        0,
        TABLE_ID_PAT,
        &pat_body(),
    ));
    input.extend_from_slice(&psi_section_packets_section_numbers(
        PMT_PID_UNDER_TEST,
        0,
        TABLE_ID_PMT,
        section,
        last,
        &pmt_body(ES_PID_UNDER_TEST, STREAM_TYPE_AVC),
    ));
    let pes = pes_packet(ES_STREAM_ID_VIDEO, 0, Some(0), &au);
    input.extend_from_slice(&pes_packets(ES_PID_UNDER_TEST, 0, &pes));
    input
}

#[test]
fn a_multisection_pmt_is_ignored_but_a_single_section_is_accepted() {
    for (section, last, expected) in [(1u8, 0u8, false), (0, 1, false), (0, 0, true)] {
        let bytes = avc_ts_with_pmt_sections(section, last);
        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&bytes).expect("feed");
        demux.finish().expect("finish");
        let added = std::iter::from_fn(|| demux.poll_event())
            .any(|e| matches!(e, DemuxEvent::TrackAdded(_)));
        assert_eq!(
            added, expected,
            "PMT section {section} last {last} accepted={expected}"
        );
    }
}

fn payload_packet(pid: Pid, cc: u8, pusi: bool, payload: &[u8]) -> [u8; TS_PACKET_SIZE] {
    use mpeg_ts::ts::{AdaptationFieldControl, TsHeader};
    let mut packet = null_packet();
    TsHeader {
        tei: false,
        pusi,
        pid,
        scrambling: ScramblingControl::NotScrambled,
        adaptation_field_control: AdaptationFieldControl::PayloadOnly,
        continuity_counter: ContinuityCounter::from_wire_masked(cc),
    }
    .serialize_into(&mut packet[..4])
    .expect("header");
    packet[4..4 + payload.len()].copy_from_slice(payload);
    packet
}

fn empty_adaptation_packet(pid: Pid, cc: u8, payload: &[u8]) -> [u8; TS_PACKET_SIZE] {
    use mpeg_ts::ts::{AdaptationFieldControl, TsHeader};
    let mut packet = null_packet();
    TsHeader {
        tei: false,
        pusi: false,
        pid,
        scrambling: ScramblingControl::NotScrambled,
        adaptation_field_control: AdaptationFieldControl::AdaptationAndPayload,
        continuity_counter: ContinuityCounter::from_wire_masked(cc),
    }
    .serialize_into(&mut packet[..4])
    .expect("header");
    packet[4] = 0;
    packet[5..5 + payload.len()].copy_from_slice(payload);
    packet
}

#[test]
fn a_zero_length_adaptation_field_is_not_a_signalled_discontinuity() {
    let pid = Pid::from_const(0x0411);
    let mut input = Vec::new();
    for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
        input.extend_from_slice(&null_packet());
    }
    input.extend_from_slice(&payload_packet(
        pid,
        0,
        true,
        &[0x00, 0x00, 0x01, 0xE0, 0x00, 0x00],
    ));
    let mut payload = alloc::vec![0x00u8; TS_MAX_PAYLOAD_BYTES - 1];
    payload[0] = 0x80;
    input.extend_from_slice(&empty_adaptation_packet(pid, 2, &payload));
    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&input).expect("feed");
    demux.finish().expect("finish");
    let events: Vec<DemuxEvent> = std::iter::from_fn(|| demux.poll_event()).collect();
    assert!(
        events.iter().any(|e| matches!(
            e,
            DemuxEvent::InputDegraded {
                kind: InputDegradation::ContinuityGap {
                    expected: 1,
                    got: 2
                },
                ..
            }
        )),
        "a zero-length adaptation field carries no indicator: {events:?}"
    );
}

fn video_ts_with_unbounded_pes() -> Vec<u8> {
    let (sps, pps, _) = real_avc_parameter_sets();
    let idr = [0x65u8, 0x88, 0x84, 0x51];
    let au = annexb_au(&[&sps, &pps, &idr]);
    let mut pes = alloc::vec![0x00, 0x00, 0x01, 0xE0, 0x00, 0x00];
    pes.extend_from_slice(&[0x80, 0x80, 0x05, 0x21, 0x00, 0x01, 0x00, 0x01]);
    pes.extend_from_slice(&au);
    let mut input = Vec::new();
    for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
        input.extend_from_slice(&null_packet());
    }
    input.extend_from_slice(&psi_section_packets(
        PAT_PID_UNDER_TEST,
        0,
        TABLE_ID_PAT,
        &pat_body(),
    ));
    input.extend_from_slice(&psi_section_packets(
        PMT_PID_UNDER_TEST,
        0,
        TABLE_ID_PMT,
        &pmt_body(ES_PID_UNDER_TEST, STREAM_TYPE_AVC),
    ));
    input.extend_from_slice(&pes_packets(ES_PID_UNDER_TEST, 0, &pes));
    input
}

#[test]
fn an_unbounded_video_pes_is_flushed_whole_at_end_of_input() {
    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&video_ts_with_unbounded_pes()).expect("feed");
    demux.finish().expect("finish");
    let events: Vec<DemuxEvent> = std::iter::from_fn(|| demux.poll_event()).collect();
    assert!(
        events
            .iter()
            .any(|e| matches!(e, DemuxEvent::TrackAdded(_))),
        "a declared-length-0 PES is flushed at end of input: {events:?}"
    );
}

#[test]
fn a_bounded_pes_short_of_its_declared_length_is_not_flushed() {
    let es = adts_frame(0);
    let declared = (es.len() + 1_000) as u16;
    let mut pes = alloc::vec![0x00, 0x00, 0x01, 0xBD];
    pes.extend_from_slice(&declared.to_be_bytes());
    pes.extend_from_slice(&[0x80, 0x80, 0x05, 0x21, 0x00, 0x01, 0x00, 0x01]);
    pes.extend_from_slice(&es);
    let mut input = Vec::new();
    for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
        input.extend_from_slice(&null_packet());
    }
    input.extend_from_slice(&psi_section_packets(
        PAT_PID_UNDER_TEST,
        0,
        TABLE_ID_PAT,
        &pat_body(),
    ));
    input.extend_from_slice(&psi_section_packets(
        PMT_PID_UNDER_TEST,
        0,
        TABLE_ID_PMT,
        &pmt_body(ES_PID_UNDER_TEST, STREAM_TYPE_AAC_ADTS),
    ));
    input.extend_from_slice(&pes_packets(ES_PID_UNDER_TEST, 0, &pes));
    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&input).expect("feed");
    demux.finish().expect("finish");
    let events: Vec<DemuxEvent> = std::iter::from_fn(|| demux.poll_event()).collect();
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, DemuxEvent::TrackAdded(_))),
        "a truncated bounded PES is not flushed as complete: {events:?}"
    );
}

fn pcr_only_packet(pid: Pid, base: u64, cc: u8) -> [u8; TS_PACKET_SIZE] {
    use mpeg_ts::ts::{AdaptationField, AdaptationFieldControl, Pcr, TsHeader};
    let mut adaptation = AdaptationField::new();
    adaptation.pcr = Some(Pcr::from_parts(base, 0).expect("valid PCR"));
    let body_len = adaptation.serialized_len();
    let mut packet = null_packet();
    TsHeader {
        tei: false,
        pusi: false,
        pid,
        scrambling: ScramblingControl::NotScrambled,
        adaptation_field_control: AdaptationFieldControl::AdaptationOnly,
        continuity_counter: ContinuityCounter::from_wire_masked(cc),
    }
    .serialize_into(&mut packet[..4])
    .expect("header");
    packet[4] = u8::try_from(body_len).expect("adaptation length");
    adaptation
        .serialize_into(&mut packet[5..])
        .expect("adaptation field");
    packet
}

#[test]
fn a_resync_loss_is_reported_before_the_packet_after_the_gap() {
    let mut input = Vec::new();
    for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
        input.extend_from_slice(&null_packet());
    }
    input.extend_from_slice(&psi_section_packets(
        PAT_PID_UNDER_TEST,
        0,
        TABLE_ID_PAT,
        &pat_body(),
    ));
    input.extend_from_slice(&psi_section_packets(
        PMT_PID_UNDER_TEST,
        0,
        TABLE_ID_PMT,
        &pmt_body_with_pcr_pid(ES_PID_UNDER_TEST, STREAM_TYPE_AVC, ES_PID_UNDER_TEST),
    ));
    input.extend_from_slice(&alloc::vec![0u8; 512]);
    input.extend_from_slice(&pcr_only_packet(ES_PID_UNDER_TEST, 90_000, 0));

    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&input).expect("feed");
    demux.finish().expect("finish");
    let events: Vec<DemuxEvent> = std::iter::from_fn(|| demux.poll_event()).collect();
    let loss = events.iter().position(|e| {
        matches!(
            e,
            DemuxEvent::InputDegraded {
                kind: InputDegradation::SyncLoss { .. },
                ..
            }
        )
    });
    let clock = events
        .iter()
        .position(|e| matches!(e, DemuxEvent::ClockReference { .. }));
    let (Some(loss), Some(clock)) = (loss, clock) else {
        panic!("expected both a SyncLoss and a ClockReference: {events:?}");
    };
    assert!(
        loss < clock,
        "the loss is reported before the first packet after the gap"
    );
}

// ── audit 22 round 2: damaged-promotion re-probe skip and carry clearing ─

#[test]
fn a_damaged_promotion_clears_the_skip_on_invalid_sets_alone() {
    let (sps, pps, _) = real_avc_parameter_sets();
    let idr = [0x65u8, 0x88, 0x84, 0x31];
    let mut demux = StreamingTsDemux::new(test_limits());
    demux
        .feed(&avc_ts_over(
            &alloc::vec![annexb_au(&[&sps, &pps, &idr]); 2],
        ))
        .expect("feed");
    while demux.poll_event().is_some() {}
    let stream = demux.streams.get_mut(&ES_PID_UNDER_TEST).expect("stream");
    if let Some(TrackState::Live(live)) = stream.track.as_mut() {
        live.skip_next_reprobe = true;
    }
    let mut bad_sps = sps.clone();
    bad_sps[0] |= 0x80;
    let invalid = annexb_au(&[&bad_sps, &idr]);
    let mut events = VecDeque::new();
    advance_track(
        stream,
        ES_PID_UNDER_TEST,
        &bytes::Bytes::copy_from_slice(&invalid),
        0,
        0,
        DtsSource::Interpolated,
        &mut events,
    )
    .expect("invalid-only AU");
    assert!(
        events.iter().any(|e| matches!(
            e,
            DemuxEvent::InputDegraded {
                track: Some(_),
                kind: InputDegradation::InvalidParameterSet,
                ..
            }
        )),
        "damage on a live track names the track"
    );
    let live = match stream.track.as_ref() {
        Some(TrackState::Live(live)) => live,
        _ => panic!("expected Live"),
    };
    assert!(
        !live.skip_next_reprobe,
        "invalid sets alone clear the re-probe skip"
    );

    if let Some(TrackState::Live(live)) = stream.track.as_mut() {
        live.skip_next_reprobe = true;
    }
    let clean = annexb_au(&[&[0x65, 0x88, 0x84, 0x32]]);
    let mut events = VecDeque::new();
    advance_track(
        stream,
        ES_PID_UNDER_TEST,
        &bytes::Bytes::copy_from_slice(&clean),
        0,
        0,
        DtsSource::Interpolated,
        &mut events,
    )
    .expect("clean AU");
    let live = match stream.track.as_ref() {
        Some(TrackState::Live(live)) => live,
        _ => panic!("expected Live"),
    };
    assert!(
        live.skip_next_reprobe,
        "an AU with neither a change nor damage leaves the skip armed"
    );
}

#[test]
fn clearing_a_carried_audio_tail_flushes_the_held_unit_and_drops_the_rest() {
    let bytes = std::fs::read(test_fixtures::path("ts/dolby/eac3.ts")).expect("eac3 fixture");
    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&bytes).expect("feed");
    while demux.poll_event().is_some() {}
    let pid = *demux
        .streams
        .iter()
        .find(|(_, s)| {
            matches!(
                &s.track,
                Some(TrackState::Live(live))
                    if matches!(live.kind, LiveKind::Audio { kind: AudioKind::Eac3, .. })
            )
        })
        .map(|(pid, _)| pid)
        .expect("a live E-AC-3 track");
    let stream = demux.streams.get_mut(&pid).expect("stream");
    let held = eac3_frame(3);
    if let Some(TrackState::Live(live)) = stream.track.as_mut()
        && let LiveKind::Audio { anchor, .. } = &mut live.kind
    {
        anchor.seed = Some(AudioAnchorSeed {
            next_dts: 500,
            next_pts: 600,
            anchor_dts_uw: 0,
            anchor_pts_uw: 0,
            ticks_since_anchor: 0,
        });
        anchor.carry = held.clone();
        anchor.hold_final_au = true;
    } else {
        panic!("expected a live audio track");
    }
    let mut events = VecDeque::new();
    clear_audio_carry(stream, &mut events).expect("clear");
    assert!(
        events
            .iter()
            .any(|e| matches!(e, DemuxEvent::Sample { .. }))
    );
    let live = match stream.track.as_ref() {
        Some(TrackState::Live(live)) => live,
        _ => panic!("expected Live"),
    };
    let LiveKind::Audio { anchor, .. } = &live.kind else {
        panic!("expected audio");
    };
    assert!(anchor.carry.is_empty(), "the stale tail is dropped");
}

#[test]
fn a_split_eac3_header_resolves_from_the_joined_window() {
    let au = test_harness::ac3::seven_one_eac3_es();
    let mut demux = StreamingTsDemux::new(test_limits());
    demux
        .feed(&eac3_pes_ts(&[
            au[..6].to_vec(),
            au[6..].to_vec(),
            au.clone(),
            au.clone(),
        ]))
        .expect("feed");
    let added = std::iter::from_fn(|| demux.poll_event())
        .any(|e| matches!(e, DemuxEvent::TrackAdded(_)));
    assert!(
        added,
        "a header split across two PES resolves from the joined window"
    );
}

#[test]
fn a_small_mpegh_config_is_below_the_limit() {
    let payload = alloc::vec![0x0B, 0xAA];
    let word: u32 = (1u32 << 13) | (payload.len() as u32 & 0x7FF);
    let mut data = alloc::vec![(word >> 8) as u8, word as u8];
    data.extend_from_slice(&payload);
    assert_eq!(find_mpegh3da_config(&data), Some(payload.as_slice()));
    let mut probe = ConfigProbe::MpegH;
    assert!(
        finalize_probe(
            Codec::MpegH,
            &[],
            &mut probe,
            &data,
            &mut broadcast_bitstream::Findings::new()
        )
        .is_some(),
        "a small config is not oversized"
    );
}

#[test]
fn an_he_aac_probe_sets_the_output_to_core_duration_scale() {
    use broadcast_core::Serialize;
    use dvb_si::descriptors::aac::{AacDescriptor, AacExtension};
    let descriptor = AacDescriptor {
        profile_and_level: 0x58,
        extension: Some(AacExtension::new(false, Some(0x43), &[])),
    };
    let descriptors = descriptor.try_to_bytes().expect("descriptor");
    let body = alloc::vec![0x11u8; 100];
    let len = ADTS_HEADER_SIZE + body.len();
    let mut frame =
        broadcast_bitstream::aac_asc::build_adts_header(1, 7, 2, len as u16).to_vec();
    frame.extend_from_slice(&body);
    let mut probe = ConfigProbe::Aac;
    let (config, _, kind) = finalize_probe(
        Codec::Aac,
        &descriptors,
        &mut probe,
        &frame,
        &mut broadcast_bitstream::Findings::new(),
    )
    .expect("resolves");
    assert_eq!(config.audio_sample_rate(), Some(44_100));
    match kind {
        LiveKind::Audio { anchor, .. } => {
            assert_eq!(
                anchor.duration_scale, 2,
                "44.1 kHz output over 22.05 kHz core"
            );
        }
        _ => panic!("expected audio"),
    }
}

const HOSTILE_PROGRAMS_PER_PAT_SECTION: usize = 250;
const HOSTILE_FIRST_PMT_PID: u16 = 0x0100;
const HOSTILE_FIRST_ES_PID: u16 = 0x1000;
const HOSTILE_VIDEO_PIDS_PER_PROGRAM_STREAM_TYPE: u8 = 0x1B;

/// `programs` programmes, each with its own PMT PID and one H.264 PID that
/// never sends a packet.
fn silent_programmes_ts(programs: usize) -> Vec<u8> {
    let mut ts = Vec::new();
    let mut pat_cc = 0u8;
    for first in (0..programs).step_by(HOSTILE_PROGRAMS_PER_PAT_SECTION) {
        let last = (first + HOSTILE_PROGRAMS_PER_PAT_SECTION).min(programs);
        let mut body = Vec::new();
        for i in first..last {
            body.extend_from_slice(&((i + 1) as u16).to_be_bytes());
            body.extend_from_slice(
                &(0xE000 | (HOSTILE_FIRST_PMT_PID + i as u16)).to_be_bytes(),
            );
        }
        let packets = psi_section_packets(PAT_PID_UNDER_TEST, pat_cc, TABLE_ID_PAT, &body);
        pat_cc = pat_cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
        ts.extend_from_slice(&packets);
    }
    for i in 0..programs {
        ts.extend(psi_section_packets_for(
            Pid::from_wire_masked(HOSTILE_FIRST_PMT_PID + i as u16),
            0,
            TABLE_ID_PMT,
            (i + 1) as u16,
            &pmt_body(
                Pid::from_wire_masked(HOSTILE_FIRST_ES_PID + i as u16),
                HOSTILE_VIDEO_PIDS_PER_PROGRAM_STREAM_TYPE,
            ),
        ));
    }
    ts
}

const HOSTILE_PROGRAMMES: usize = 1000;
const REAL_PMT_PID: Pid = Pid::from_const(0x0E00);
const REAL_AUDIO_PID: Pid = Pid::from_const(0x0E01);
const REAL_PROGRAM_NUMBER: u16 = 0x0E00;
const WARM_UP_FRAMES: usize = 40;
const STEADY_FRAMES: usize = 100;
const WALL_BOUND_SECS: u64 = 20;

fn hostile_set_with_a_real_audio_programme() -> Vec<u8> {
    let mut ts = silent_programmes_ts(HOSTILE_PROGRAMMES);
    let mut body = Vec::new();
    body.extend_from_slice(&REAL_PROGRAM_NUMBER.to_be_bytes());
    body.extend_from_slice(&(0xE000 | REAL_PMT_PID.value()).to_be_bytes());
    ts.extend(psi_section_packets(
        PAT_PID_UNDER_TEST,
        15,
        TABLE_ID_PAT,
        &body,
    ));
    ts.extend(psi_section_packets_for(
        REAL_PMT_PID,
        0,
        TABLE_ID_PMT,
        REAL_PROGRAM_NUMBER,
        &pmt_body(REAL_AUDIO_PID, STREAM_TYPE_MPEG2_AUDIO),
    ));
    ts
}

fn audio_frames(first: usize, count: usize, cc: &mut u8) -> Vec<u8> {
    let mut out = Vec::new();
    for n in first..first + count {
        let pes = pes_packet(
            ES_STREAM_ID_MPEG_AUDIO,
            CARRY_BASE_PTS_90K + n as i64 * 2160,
            None,
            &mp2_frame(n),
        );
        let packets = pes_packets(REAL_AUDIO_PID, *cc, &pes);
        *cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
        out.extend_from_slice(&packets);
    }
    out
}

#[test]
fn silent_programmes_cost_no_promotion_work_per_null_packet() {
    let mut demux = StreamingTsDemux::new(test_limits());
    demux
        .feed(&silent_programmes_ts(HOSTILE_PROGRAMMES))
        .expect("setup");
    let before = probe_counter::promote_visits();
    let started = std::time::Instant::now();
    let nulls: Vec<u8> = (0..HOSTILE_PROGRAMMES)
        .flat_map(|_| null_packet())
        .collect();
    demux.feed(&nulls).expect("nulls");
    assert_eq!(
        probe_counter::promote_visits() - before,
        0,
        "a null packet must not run a promotion pass"
    );
    assert!(started.elapsed().as_secs() < WALL_BOUND_SECS);
}

#[test]
fn silent_programmes_cost_no_promotion_work_per_live_packet() {
    let mut demux = StreamingTsDemux::new(test_limits());
    demux
        .feed(&hostile_set_with_a_real_audio_programme())
        .expect("setup");
    let mut cc = 0u8;
    demux
        .feed(&audio_frames(0, WARM_UP_FRAMES, &mut cc))
        .expect("warm up");
    let mut live = false;
    while let Some(event) = demux.poll_event() {
        live |= matches!(event, DemuxEvent::TrackAdded(_));
    }
    assert!(live, "the real audio track resolved");
    let before = probe_counter::promote_visits();
    let started = std::time::Instant::now();
    demux
        .feed(&audio_frames(WARM_UP_FRAMES, STEADY_FRAMES, &mut cc))
        .expect("steady");
    assert_eq!(
        probe_counter::promote_visits() - before,
        0,
        "a packet on a Live track must not run a promotion pass"
    );
    assert!(started.elapsed().as_secs() < WALL_BOUND_SECS);
}

const LOCK_PADDING_PACKETS: usize = 8;

fn limit_reports(demux: &mut StreamingTsDemux) -> usize {
    let mut reports = 0;
    while let Some(event) = demux.poll_event() {
        if let DemuxEvent::Damage(damage) = event
            && damage.kind() == DamageKind::LimitReached
        {
            reports += 1;
        }
    }
    reports
}

#[test]
fn programmes_past_the_caller_limit_are_reported_once_and_not_tracked() {
    let limit = 10;
    let mut demux = StreamingTsDemux::new(TsDemuxLimits {
        max_programs: limit,
        ..test_limits()
    });
    let ts = silent_programmes_ts(50);
    demux.feed(&ts).expect("feed");
    demux.feed(&ts).expect("a repeated PAT");
    assert_eq!(demux.pmt_reasm.len(), limit);
    assert_eq!(limit_reports(&mut demux), 1);
}

#[test]
fn elementary_pids_past_the_caller_limit_are_reported_once_and_not_tracked() {
    let limit = 3;
    let mut demux = StreamingTsDemux::new(TsDemuxLimits {
        max_es_pids: limit,
        ..test_limits()
    });
    let pids: Vec<(Pid, u8)> = (0..20)
        .map(|i| (Pid::from_wire_masked(0x0200 + i), STREAM_TYPE_MPEG2_AUDIO))
        .collect();
    let mut ts = psi_section_packets(PAT_PID_UNDER_TEST, 0, TABLE_ID_PAT, &pat_body());
    ts.extend(psi_section_packets(
        PMT_PID_UNDER_TEST,
        0,
        TABLE_ID_PMT,
        &pmt_body_multi(&pids),
    ));
    for _ in 0..LOCK_PADDING_PACKETS {
        ts.extend_from_slice(&null_packet());
    }
    demux.feed(&ts).expect("feed");
    assert_eq!(demux.streams.len(), limit);
    assert_eq!(demux.es_seen.len(), limit);
    assert_eq!(limit_reports(&mut demux), 1);
}

#[test]
fn dropping_many_pids_in_one_pmt_version_scans_the_order_lists_once() {
    const DECLARED: usize = 150;
    let mut demux = StreamingTsDemux::new(test_limits());
    let pids: Vec<(Pid, u8)> = (0..DECLARED)
        .map(|i| {
            (
                Pid::from_wire_masked(0x0200 + i as u16),
                STREAM_TYPE_MPEG2_AUDIO,
            )
        })
        .collect();
    let mut ts = psi_section_packets(PAT_PID_UNDER_TEST, 0, TABLE_ID_PAT, &pat_body());
    let v0 = pmt_body_multi(&pids);
    ts.extend(psi_section_packets_versioned(
        PMT_PID_UNDER_TEST,
        0,
        TABLE_ID_PMT,
        PROGRAM_NUMBER_UNDER_TEST,
        0,
        &v0,
    ));
    for _ in 0..LOCK_PADDING_PACKETS {
        ts.extend_from_slice(&null_packet());
    }
    demux.feed(&ts).expect("v0");
    assert_eq!(demux.streams.len(), DECLARED);
    let survivor = [(Pid::from_wire_masked(0x0200), STREAM_TYPE_MPEG2_AUDIO)];
    let before = probe_counter::promote_visits();
    let mut v1 = psi_section_packets_versioned(
        PMT_PID_UNDER_TEST,
        1,
        TABLE_ID_PMT,
        PROGRAM_NUMBER_UNDER_TEST,
        1,
        &pmt_body_multi(&survivor),
    );
    for _ in 0..LOCK_PADDING_PACKETS {
        v1.extend_from_slice(&null_packet());
    }
    demux.feed(&v1).expect("v1");
    assert_eq!(demux.streams.len(), 1);
    let visits = probe_counter::promote_visits() - before;
    assert!(
        visits <= (DECLARED * 4) as u64,
        "{visits} visits to drop {DECLARED} PIDs"
    );
}

const AUDIO_PID_UNDER_TEST: Pid = Pid::from_const(0x0200);

fn stuffed_ts_packet(pid: Pid, pusi: bool, cc: u8, payload: &[u8]) -> [u8; TS_PACKET_SIZE] {
    let mut p = [0xFFu8; TS_PACKET_SIZE];
    p[0] = 0x47;
    p[1] = ((pid.value() >> 8) as u8 & PID_HI_MASK) | if pusi { 0x40 } else { 0 };
    p[2] = (pid.value() & 0xFF) as u8;
    let room = TS_PACKET_SIZE - 4;
    if payload.len() >= room {
        p[3] = 0x10 | (cc & 0x0F);
        p[4..].copy_from_slice(&payload[..room]);
    } else {
        p[3] = 0x30 | (cc & 0x0F);
        let af_len = room - 1 - payload.len();
        p[4] = af_len as u8;
        if af_len > 0 {
            p[5] = 0;
        }
        p[TS_PACKET_SIZE - payload.len()..].copy_from_slice(payload);
    }
    p
}

fn audio_tables_ts() -> Vec<u8> {
    let mut ts = psi_section_packets(PAT_PID_UNDER_TEST, 0, TABLE_ID_PAT, &pat_body());
    ts.extend(psi_section_packets(
        PMT_PID_UNDER_TEST,
        0,
        TABLE_ID_PMT,
        &pmt_body(AUDIO_PID_UNDER_TEST, STREAM_TYPE_MPEG2_AUDIO),
    ));
    for _ in 0..LOCK_PADDING_PACKETS {
        ts.extend_from_slice(&null_packet());
    }
    ts
}

#[test]
fn a_pes_header_split_across_packets_keeps_its_declared_length() {
    const DECLARED: u16 = 1000;
    const HEADER_HALF: usize = 3;
    let header = [
        0x00,
        0x00,
        0x01,
        0xC0,
        (DECLARED >> 8) as u8,
        DECLARED as u8,
    ];
    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&audio_tables_ts()).expect("tables");
    demux
        .feed(&stuffed_ts_packet(
            AUDIO_PID_UNDER_TEST,
            true,
            0,
            &header[..HEADER_HALF],
        ))
        .expect("first half");
    demux
        .feed(&stuffed_ts_packet(
            AUDIO_PID_UNDER_TEST,
            false,
            1,
            &header[HEADER_HALF..],
        ))
        .expect("second half");
    let stream = demux.streams.get(&AUDIO_PID_UNDER_TEST).expect("stream");
    assert_eq!(stream.pes_declared_len, DECLARED);
}

#[test]
fn a_pre_pmt_buffer_charges_its_entries_and_forgets_replayed_pids() {
    const PIDS: u16 = 100;
    const BUDGET: usize = 10_000;
    let mut demux = StreamingTsDemux::new(TsDemuxLimits {
        max_unattributed_bytes: BUDGET,
        ..test_limits()
    });
    let mut ts = Vec::new();
    for _ in 0..LOCK_PADDING_PACKETS {
        ts.extend_from_slice(&null_packet());
    }
    for pid in 0..PIDS {
        ts.extend_from_slice(&stuffed_ts_packet(
            Pid::from_wire_masked(0x0300 + pid),
            true,
            0,
            &[0xAA],
        ));
    }
    demux.feed(&ts).expect("unclaimed payloads");
    let held: usize = demux.unattributed.values().map(VecDeque::len).sum();
    assert!(held > 0);
    assert!(
        held * PendingPacket::cost_of(1) <= BUDGET,
        "{held} one-byte entries held under a {BUDGET}-byte bound"
    );

    let claimed: Vec<(Pid, u8)> = (0..PIDS)
        .map(|pid| (Pid::from_wire_masked(0x0300 + pid), STREAM_TYPE_MPEG2_AUDIO))
        .collect();
    let mut tables = psi_section_packets(PAT_PID_UNDER_TEST, 0, TABLE_ID_PAT, &pat_body());
    tables.extend(psi_section_packets(
        PMT_PID_UNDER_TEST,
        0,
        TABLE_ID_PMT,
        &pmt_body_multi(&claimed),
    ));
    for _ in 0..LOCK_PADDING_PACKETS {
        tables.extend_from_slice(&null_packet());
    }
    demux.feed(&tables).expect("tables");
    assert!(demux.unattributed.is_empty());
    assert_eq!(demux.unattributed_bytes, 0);
    assert_eq!(demux.unattributed_order.len(), 0);
}

const SECTION_PID_UNDER_TEST: Pid = Pid::from_const(0x0210);
const DSMCC_SECTIONS: u8 = 0x0B;
const PRIVATE_SECTION_TABLE_ID: u8 = 0xFC;
const SECTION_BODY_LEN: usize = 300;

fn section_tables_ts() -> Vec<u8> {
    let mut ts = psi_section_packets(PAT_PID_UNDER_TEST, 0, TABLE_ID_PAT, &pat_body());
    ts.extend(psi_section_packets(
        PMT_PID_UNDER_TEST,
        0,
        TABLE_ID_PMT,
        &pmt_body(SECTION_PID_UNDER_TEST, DSMCC_SECTIONS),
    ));
    for _ in 0..LOCK_PADDING_PACKETS {
        ts.extend_from_slice(&null_packet());
    }
    ts
}

fn two_packet_section(second_cc: u8, scrambled: bool) -> Vec<u8> {
    let mut section = alloc::vec![
        PRIVATE_SECTION_TABLE_ID,
        0x30 | (SECTION_BODY_LEN >> 8) as u8,
        SECTION_BODY_LEN as u8,
    ];
    section.extend(core::iter::repeat_n(0x5A, SECTION_BODY_LEN));
    let mut payload = alloc::vec![0u8];
    payload.extend_from_slice(&section);
    let room = TS_PACKET_SIZE - 4;
    let mut first = stuffed_ts_packet(SECTION_PID_UNDER_TEST, true, 0, &payload[..room]);
    let mut second =
        stuffed_ts_packet(SECTION_PID_UNDER_TEST, false, second_cc, &payload[room..]);
    if scrambled {
        first[3] |= 0x80;
        second[3] |= 0x80;
    }
    let mut out = first.to_vec();
    out.extend_from_slice(&second);
    for _ in 0..LOCK_PADDING_PACKETS {
        out.extend_from_slice(&null_packet());
    }
    out
}

fn samples_after(extra: &[u8]) -> usize {
    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&section_tables_ts()).expect("tables");
    demux.feed(extra).expect("section");
    demux.finish().expect("finish");
    let mut samples = 0;
    while let Some(event) = demux.poll_event() {
        samples += usize::from(matches!(event, DemuxEvent::Sample { .. }));
    }
    samples
}

#[test]
fn a_section_split_across_a_continuity_gap_is_not_delivered_as_one_unit() {
    assert_eq!(samples_after(&two_packet_section(1, false)), 1, "control");
    assert_eq!(samples_after(&two_packet_section(2, false)), 0);
}

#[test]
fn scrambled_section_packets_are_not_delivered_as_clear_data() {
    assert_eq!(samples_after(&two_packet_section(1, true)), 0);
}

#[test]
fn a_duration_past_the_sample_field_saturates_and_is_reported() {
    const OVER_U32: i128 = u32::MAX as i128 + 1;
    for (gap, expect, reports) in [
        (OVER_U32, u32::MAX, 1usize),
        (OVER_U32 + 4, u32::MAX, 1),
        (u32::MAX as i128, u32::MAX, 0),
    ] {
        for from_pts in [false, true] {
            let mut events = VecDeque::new();
            let mut pending = None;
            let mut last_duration = 0u32;
            for stamp in [0i128, gap] {
                advance_one_behind(
                    &mut pending,
                    &mut last_duration,
                    OneBehindAu {
                        data: alloc::vec![0u8; 4].into(),
                        is_sync: false,
                        damaged: false,
                        pts_uw: stamp,
                        dts_uw: stamp,
                        dts_source: DtsSource::Wire,
                        display: None,
                        pending_events: PendingDisplayEvents::default(),
                    },
                    from_pts,
                    TrackId::new(1),
                    EventProvenance::default(),
                    &mut events,
                );
            }
            let durations: Vec<Option<u32>> = events
                .iter()
                .filter_map(|e| match e {
                    DemuxEvent::Sample { sample, .. } => {
                        Some(sample.timing.and_then(|t| t.duration()))
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(durations, alloc::vec![Some(expect)], "gap {gap}");
            let damage = events
                .iter()
                .filter(|e| matches!(e, DemuxEvent::Damage(_)))
                .count();
            assert_eq!(damage, reports, "gap {gap}");
        }
    }
}

#[test]
fn only_ac4_carries_more_than_the_other_framings_largest_frame() {
    assert!(audio_carry_limit(&AudioKind::Ac4 { sample_delta: 1 }) > AUDIO_CARRY_MAX_BYTES);
    assert_eq!(audio_carry_limit(&AudioKind::Eac3), AUDIO_CARRY_MAX_BYTES);
    assert_eq!(audio_carry_limit(&AudioKind::Dts), AUDIO_CARRY_MAX_BYTES);
}

const FIRST_PROGRAMME_PMT: Pid = Pid::from_const(0x1000);
const SECOND_PROGRAMME_PMT: Pid = Pid::from_const(0x1001);
const THIRD_PROGRAMME_PMT: Pid = Pid::from_const(0x1002);
const AUDIO_FRAMES_PER_PHASE: usize = 30;

fn pat_version(version: u8, entries: &[(u16, Pid)]) -> Vec<u8> {
    let mut body = Vec::new();
    for (program, pid) in entries {
        body.extend_from_slice(&program.to_be_bytes());
        body.extend_from_slice(&(0xE000 | pid.value()).to_be_bytes());
    }
    psi_section_packets_versioned(
        PAT_PID_UNDER_TEST,
        version,
        TABLE_ID_PAT,
        PROGRAM_NUMBER_UNDER_TEST,
        version,
        &body,
    )
}

fn pmt_version(pmt_pid: Pid, program: u16, version: u8, audio: Pid) -> Vec<u8> {
    psi_section_packets_versioned(
        pmt_pid,
        version,
        TABLE_ID_PMT,
        program,
        version,
        &pmt_body(audio, STREAM_TYPE_MPEG2_AUDIO),
    )
}

fn audio_run(pid: Pid, first_cc: u8, first_frame: usize) -> Vec<u8> {
    let mut cc = first_cc;
    let mut out = Vec::new();
    for n in first_frame..first_frame + AUDIO_FRAMES_PER_PHASE {
        let pes = pes_packet(
            ES_STREAM_ID_MPEG_AUDIO,
            CARRY_BASE_PTS_90K + n as i64 * 2160,
            None,
            &mp2_frame(n),
        );
        let packets = pes_packets(pid, cc, &pes);
        cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
        out.extend_from_slice(&packets);
    }
    out
}

#[derive(Debug, PartialEq, Eq)]
enum Roster {
    Added(u16, u32),
    Removed(u32),
    Sample(u32),
}

fn roster(demux: &mut StreamingTsDemux) -> Vec<Roster> {
    let mut out = Vec::new();
    while let Some(event) = demux.poll_event() {
        match event {
            DemuxEvent::TrackAdded(spec) => out.push(Roster::Added(
                spec.source_pid.map_or(0, |p| p.value()),
                spec.track_id.value(),
            )),
            DemuxEvent::TrackRemoved { track_id, .. } => {
                out.push(Roster::Removed(track_id.value()));
            }
            DemuxEvent::Sample { track_id, .. } => out.push(Roster::Sample(track_id.value())),
            _ => {}
        }
    }
    out
}

fn padded(mut ts: Vec<u8>) -> Vec<u8> {
    for _ in 0..LOCK_PADDING_PACKETS {
        ts.extend_from_slice(&null_packet());
    }
    ts
}

#[test]
fn a_programme_dropped_from_the_pat_loses_its_tracks_and_frees_its_pids() {
    let mut demux = StreamingTsDemux::new(test_limits());
    let mut ts = pat_version(0, &[(1, FIRST_PROGRAMME_PMT)]);
    ts.extend(pmt_version(FIRST_PROGRAMME_PMT, 1, 0, AUDIO_PID_UNDER_TEST));
    ts.extend(audio_run(AUDIO_PID_UNDER_TEST, 0, 0));
    demux.feed(&padded(ts)).expect("first programme");
    let first = roster(&mut demux);
    assert!(first.contains(&Roster::Added(AUDIO_PID_UNDER_TEST.value(), 1)));
    assert!(first.contains(&Roster::Sample(1)));

    let mut ts = pat_version(1, &[(2, SECOND_PROGRAMME_PMT)]);
    ts.extend(pmt_version(SECOND_PROGRAMME_PMT, 2, 1, FIRST_PROGRAMME_PMT));
    ts.extend(audio_run(FIRST_PROGRAMME_PMT, 1, 0));
    demux.feed(&padded(ts)).expect("second programme");
    let second = roster(&mut demux);
    assert!(
        second.contains(&Roster::Removed(1)),
        "the dropped programme's track is removed: {second:?}"
    );
    assert!(
        second.contains(&Roster::Added(FIRST_PROGRAMME_PMT.value(), 2)),
        "the old PMT PID now carries an elementary stream: {second:?}"
    );
    assert!(second.contains(&Roster::Sample(2)));

    let mut ts = pat_version(2, &[(3, THIRD_PROGRAMME_PMT)]);
    ts.extend(pmt_version(THIRD_PROGRAMME_PMT, 3, 2, AUDIO_PID_UNDER_TEST));
    ts.extend(audio_run(AUDIO_PID_UNDER_TEST, 8, AUDIO_FRAMES_PER_PHASE));
    demux.feed(&padded(ts)).expect("third programme");
    let third = roster(&mut demux);
    assert!(third.contains(&Roster::Removed(2)), "{third:?}");
    assert!(
        third.contains(&Roster::Added(AUDIO_PID_UNDER_TEST.value(), 3)),
        "a programme returning on its old PID is announced again: {third:?}"
    );
    assert!(third.contains(&Roster::Sample(3)));
}

const PRE_PMT_LEAD_NULLS: usize = 8;
const FRAMES_PER_PES: usize = 3;
const PES_PER_CAPTURE: usize = 3;

fn audio_frame_packets(first_frame: usize, cc: &mut u8) -> Vec<[u8; TS_PACKET_SIZE]> {
    let frames: Vec<u8> = (first_frame..first_frame + FRAMES_PER_PES)
        .flat_map(mp2_frame)
        .collect();
    let pes = pes_packet(
        ES_STREAM_ID_MPEG_AUDIO,
        CARRY_BASE_PTS_90K + first_frame as i64 * 2160,
        None,
        &frames,
    );
    let bytes = pes_packets(AUDIO_PID_UNDER_TEST, *cc, &pes);
    *cc = cc.wrapping_add((bytes.len() / TS_PACKET_SIZE) as u8);
    bytes
        .chunks_exact(TS_PACKET_SIZE)
        .map(|c| <[u8; TS_PACKET_SIZE]>::try_from(c).expect("one packet"))
        .collect()
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Arrival {
    BeforePmt,
    AfterPmt,
}

fn capture(
    arrival: Arrival,
    policy: UnitLossPolicy,
    mutate: impl Fn(usize, &mut [u8; TS_PACKET_SIZE]) -> bool,
) -> Vec<DemuxEvent> {
    let mut ts = Vec::new();
    if arrival == Arrival::AfterPmt {
        ts.extend(audio_tables_ts());
    }
    for _ in 0..PRE_PMT_LEAD_NULLS {
        ts.extend_from_slice(&null_packet());
    }
    let mut cc = 0u8;
    let mut index = 0usize;
    for unit in 0..PES_PER_CAPTURE {
        for mut packet in audio_frame_packets(unit * FRAMES_PER_PES, &mut cc) {
            if mutate(index, &mut packet) {
                ts.extend_from_slice(&packet);
            }
            index += 1;
        }
    }
    if arrival == Arrival::BeforePmt {
        ts.extend(audio_tables_ts());
    }
    let mut demux = StreamingTsDemux::new(test_limits().with_damaged_units(policy));
    demux.feed(&ts).expect("capture");
    demux.finish().expect("finish");
    std::iter::from_fn(|| demux.poll_event()).collect()
}

fn samples(events: &[DemuxEvent]) -> usize {
    events
        .iter()
        .filter(|e| matches!(e, DemuxEvent::Sample { .. }))
        .count()
}

fn flagged(events: &[DemuxEvent]) -> usize {
    events
        .iter()
        .filter(|e| matches!(e, DemuxEvent::Sample { sample, .. } if sample.flags.damaged))
        .count()
}

fn reports(events: &[DemuxEvent], kind: DamageKind) -> usize {
    events
        .iter()
        .filter(|e| matches!(e, DemuxEvent::Damage(d) if d.kind() == kind))
        .count()
}

const SECOND_PACKET_OF_FIRST_FRAME: usize = 1;
const ARRIVALS: [Arrival; 2] = [Arrival::BeforePmt, Arrival::AfterPmt];

