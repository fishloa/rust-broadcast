/// Round-4 audit 2: `probe_walked_len` describes the held window, so it must
/// never exceed the held tail (a stale length above ~58 KiB made the gate
/// demand growth past the 64 KiB tail cap, so the window was never
/// re-walked in full). One-byte PES, past `EAC3_PROBE_FULL_WALKS`, checked
/// after every TS packet.
#[test]
fn eac3_walked_len_follows_the_held_tail() {
    let real = {
        let path = test_fixtures::path("ts/dolby/eac3.ts");
        let ts = std::fs::read(path).expect("committed Dolby E-AC-3 capture");
        let media = crate::collect::media_from_ts(&ts).expect("demux real E-AC-3");
        media.tracks[0].samples[0].data.to_vec()
    };
    let mut es = real;
    for n in 0..40 {
        es.extend(eac3_dependent_frame_sized(n, 2048));
    }
    let payloads: Vec<Vec<u8>> = es.chunks(1).map(<[u8]>::to_vec).collect();
    let ts = single_es_pes_ts(STREAM_TYPE_EAC3, &payloads);
    let mut demux = StreamingTsDemux::new(test_limits());
    let mut gated_with_tail = false;
    for chunk in ts.chunks(TS_PACKET_SIZE) {
        demux.feed(chunk).expect("valid timing");
        let Some(stream) = demux.streams.get(&ES_PID_UNDER_TEST) else {
            continue;
        };
        assert!(
            stream.probe_walked_len <= stream.probe_tail.len(),
            "walked_len {} outlived the held tail ({})",
            stream.probe_walked_len,
            stream.probe_tail.len()
        );
        gated_with_tail |=
            stream.probe_walks >= EAC3_PROBE_FULL_WALKS && !stream.probe_tail.is_empty();
    }
    assert!(gated_with_tail, "the gated branch was exercised");
}

/// r04-W51 review: an AAC track must NOT report a config change merely
/// because the ADTS *frame length* varies.
///
/// The first attempt compared the raw 7-byte ADTS header as the
/// "config header", but that header carries the 13-bit
/// `aac_frame_length` — different on every single frame — so nearly every
/// AAC access unit raised `TrackUpdated` and told a consumer to rebuild
/// its init segment thousands of times a stream.
///
/// Real AAC bitstream, twice over. First: `fixtures/ts/aac-5-1-640k.ts`
/// is a real 5.1 AAC-LC capture whose ADTS frame lengths vary (ffprobe:
/// 742, 792, 763, 764, 767, 759 ...) and which must yield **zero**
/// `TrackUpdated`. Second: its elementary stream re-headered with a
/// different `channel_configuration` (5 instead of 6) and appended to the
/// same PID, which must yield **exactly one** event carrying the new
/// Table 1.19 count.
#[test]
fn aac_frame_length_variation_is_not_a_config_change() {
    let mut path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.push("..");
    path.push("fixtures");
    path.push("ts");
    path.push("aac-5-1-640k.ts");
    let source =
        std::fs::read(&path).unwrap_or_else(|e| panic!("read fixture {}: {e}", path.display()));

    let count_updates = |bytes: &[u8]| -> (usize, Vec<u16>) {
        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(bytes).expect("valid timing");
        demux.finish().expect("valid timing");
        let mut n = 0usize;
        let mut channels = Vec::new();
        while let Some(event) = demux.poll_event() {
            if let DemuxEvent::TrackUpdated(spec) = event {
                n += 1;
                if let CodecConfig::Aac { channel_count, .. } = spec.config {
                    channels.push(channel_count);
                }
            }
        }
        (n, channels)
    };

    let (updates, _) = count_updates(&source);
    assert_eq!(
        updates, 0,
        "a varying ADTS frame_length must not read as a config change; got {updates} TrackUpdated events on a real AAC capture"
    );

    // The fixture's own config, read from its recovered ASC rather than
    // assumed.

    let media = crate::collect::media_from_ts(&source).expect("demux aac fixture");
    let audio = media
        .tracks
        .iter()
        .find(|t| matches!(t.config(), CodecConfig::Aac { .. }))
        .expect("the fixture has an AAC track");
    assert!(!audio.samples.is_empty(), "fixture must carry AAC frames");
    let (sfi, seeded_channels) = match audio.config() {
        CodecConfig::Aac {
            esds,
            channel_count,
            ..
        } => {
            let dsi = esds
                .es_descriptor
                .decoder_config
                .as_ref()
                .and_then(|dc| dc.decoder_specific_info.as_ref())
                .expect("AAC esds carries a DecoderSpecificInfo");
            let asc = AudioSpecificConfig::parse(&dsi.data).expect("parse ASC");
            (asc.sampling_frequency_index().raw(), *channel_count)
        }
        _ => unreachable!(),
    };
    /// Table 1.19 configuration 6 is 5.1 (six channels) — what a real
    /// 5.1 capture must report (r04-W51).
    const SEEDED_CHANNELS: u16 = 6;
    assert_eq!(
        seeded_channels, SEEDED_CHANNELS,
        "the fixture is a real 5.1 capture, so its config is Table 1.19 configuration 6"
    );
    /// The rebuilt stream's `channel_configuration`: 5 = five channels,
    /// deliberately different from the fixture's own 5.1.
    const CONFIG_REBUILT: u8 = 5;

    const PES_PAYLOAD_BYTES: usize = 1800;
    let aac_pid = audio
        .spec
        .source_pid
        .expect("a TS-demuxed track carries its source PID");
    let mut input = source.clone();
    let mut cc = 0u8;
    let mut buf: Vec<u8> = Vec::new();
    let flush = |buf: &mut Vec<u8>, cc: &mut u8, input: &mut Vec<u8>| {
        if buf.is_empty() {
            return;
        }
        let pes = pes_packet(ES_STREAM_ID_AUDIO, 0, None, buf);
        let packets = pes_packets(aac_pid, *cc, &pes);
        *cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
        input.extend_from_slice(&packets);
        buf.clear();
    };
    // Whole frames per PES payload, as a real muxer packs them.
    for sample in &audio.samples {
        let frame_len = (ADTS_HEADER_SIZE + sample.data.len()) as u16;
        let hdr =
            broadcast_bitstream::aac_asc::build_adts_header(1, sfi, CONFIG_REBUILT, frame_len);
        if buf.len() + frame_len as usize > PES_PAYLOAD_BYTES {
            flush(&mut buf, &mut cc, &mut input);
        }
        buf.extend_from_slice(&hdr);
        buf.extend_from_slice(&sample.data);
    }
    flush(&mut buf, &mut cc, &mut input);

    let (updates, channels) = count_updates(&input);
    assert_eq!(
        updates, 1,
        "a real channel_configuration change must raise exactly one TrackUpdated, got {updates} (channels: {channels:?})"
    );
    assert_eq!(
        channels,
        vec![5],
        "the event must carry the new Table 1.19 count"
    );
}

/// r04-W47: the codec-config probes must scan only the *newest* access
/// unit, so the byte-probe work a never-resolving PID costs stays
/// proportional to the input length, not to its square.
///
/// A PID whose config never resolves (here: an AAC PID whose ADTS frames
/// claim `sampling_frequency_index` 13, which [`sfi_to_hz`] rejects, so
/// [`finalize_probe`] never returns a config) accumulates every access
/// unit into its backlog while probing. Before the fix each new access
/// unit re-walked the whole backlog with [`find_adts_sync`], whose
/// byte-by-byte sync scan is counted by the frame walk at each of its own
/// scan site -- measured, not re-derived in the test. Each access unit
/// here is one 1400-byte ADTS frame carrying no second syncword, so a
/// scan of one access unit stops at its very first probe, while the
/// pre-fix shape re-probed every earlier access unit on every push.
#[test]
fn probe_sync_scan_work_is_linear_in_the_input_not_quadratic() {
    use broadcast_bitstream::aac_asc::build_adts_header;

    /// `sampling_frequency_index` 13 (reserved) -- `sfi_to_hz` returns
    /// `None`, so the AAC probe can never finalize.
    const REJECTED_SFI: u8 = 13;
    /// Frame body bytes after the 7-byte ADTS header.
    const FRAME_BODY: usize = 1400;
    /// ADTS frames per PES access unit.
    const FRAMES_PER_AU: usize = 3;
    /// Access units fed -- chosen so the backlog stays under
    /// [`TsDemuxLimits::max_probe_backlog_bytes`] (500 × 3 × 1407 B ≈ 2.1 MiB) while the
    /// quadratic shape's total probe count still grows like
    /// `frames^2` (≈ 2.25 × 10^6), orders past the linear bound.
    const ACCESS_UNITS: usize = 500;

    let frame_len = (ADTS_HEADER_SIZE + FRAME_BODY) as u16;
    let mut frame = alloc::vec![0u8; frame_len as usize];
    frame[..ADTS_HEADER_SIZE].copy_from_slice(&build_adts_header(
        1,
        REJECTED_SFI,
        2,
        frame_len,
    ));
    let mut au = Vec::with_capacity(frame.len() * FRAMES_PER_AU);
    for _ in 0..FRAMES_PER_AU {
        au.extend_from_slice(&frame);
    }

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
    // One PES packet per access unit; CC runs continuously over the
    // whole elementary stream (each `pes_packets` call increments from
    // the value it is given).
    let mut cc = 0u8;
    for i in 0..ACCESS_UNITS {
        let pes = pes_packet(ES_STREAM_ID_AUDIO, i as i64 * 1024, None, &au);
        let packets = pes_packets(ES_PID_UNDER_TEST, cc, &pes);
        cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
        input.extend_from_slice(&packets);
    }

    let before = sync_probes();
    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&input).expect("valid timing");
    demux.finish().expect("valid timing");
    let probes = sync_probes() - before;

    // The PID must genuinely still be probing when the input ends, so this
    // measures a never-resolving probe rather than a resolved one.
    assert!(
        matches!(
            demux
                .streams
                .get(&ES_PID_UNDER_TEST)
                .and_then(|s| s.track.as_ref()),
            Some(TrackState::Probing { .. })
        ),
        "the reserved-SFI AAC PID must never resolve its config, so it stays Probing"
    );
    // Bound: per access unit, exactly one probe pass and one sync scan —
    // and the scan returns at its very first probe, because the syncword is
    // at offset 0. The total is therefore exactly twice the number of access
    // units however long each one is. Re-derived from the fixture's own
    // shape, not from the demux's internals; a backlog rescan would instead
    // be ACCESS_UNITS^2/2 = 125 000.
    let expected = ACCESS_UNITS as u64 * 2;
    assert_eq!(
        probes, expected,
        "the AAC probe must scan only the newest access unit              ({ACCESS_UNITS} accesses => {expected} probes: one pass + one              sync scan each); {probes} recorded"
    );
}

/// The same linearity bound for the two probes that walk the access unit
/// rather than scanning for a syncword — H.264 (a NAL walk) and MPEG audio
/// (a header scan counted by the frame walk) — so all three probe
/// families are covered, not just ADTS (r04-W47 review).
///
/// A never-resolving PID of each kind is built from real elementary-stream
/// bytes and flood-fed access units. The total *probe passes* must stay
/// proportional to the number of access units, never their sum of lengths.
#[test]
fn video_and_mpeg_audio_probe_work_is_linear_in_the_input() {
    /// Access units fed; comfortably more than one, so a linear bound and a
    /// quadratic one differ by orders of magnitude.
    const ACCESS_UNITS: u32 = 400;
    /// Bytes per access unit — large enough that re-walking an accumulated
    /// backlog would be unmistakable.
    const AU_BYTES: usize = 1024;

    // Real H.264 parameter sets, but deliberately *not* a decodable SPS, so
    // the H.264 probe never finalizes: take a real SPS and truncate it.
    let (sps, pps, _) = real_avc_parameter_sets();
    let broken_sps = &sps[..sps.len().min(3)];

    for (stream_type, au) in [
        // H.264: SPS and PPS present but the SPS is unusable, so
        // `decode_avc_sps` never yields a geometry and the probe stays
        // unresolved forever.
        (
            STREAM_TYPE_AVC,
            annexb_au(&[broken_sps, &pps, &[0x41u8; 8]]),
        ),
        // MPEG-1 audio: bytes that never form a valid frame header (a
        // syncword followed by a reserved bit-rate index), so the probe
        // scans the whole access unit and still never resolves.
        (
            STREAM_TYPE_MPEG1_AUDIO,
            // No syncword anywhere in the access unit.
            alloc::vec![0xE0u8; AU_BYTES],
        ),
    ] {
        let mut au = au;
        au.resize(AU_BYTES, 0x33);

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
            &pmt_body(ES_PID_UNDER_TEST, stream_type),
        ));
        let mut cc = 0u8;
        for i in 0..ACCESS_UNITS {
            let pes = pes_packet(ES_STREAM_ID_AUDIO, i as i64 * 1024, None, &au);
            let packets = pes_packets(ES_PID_UNDER_TEST, cc, &pes);
            cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
            input.extend_from_slice(&packets);
        }

        let before = sync_probes();
        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&input).expect("valid timing");
        demux.finish().expect("valid timing");
        let probes = sync_probes() - before;

        assert!(
            matches!(
                demux
                    .streams
                    .get(&ES_PID_UNDER_TEST)
                    .and_then(|s| s.track.as_ref()),
                Some(TrackState::Probing { .. }) | Some(TrackState::Abandoned)
            ),
            "stream_type {stream_type:#04X} must never resolve its config"
        );
        // Exactly one probe pass per access unit for the H.264 probe,
        // whose NAL walk has no byte-by-byte sync scanner of its own — an
        // exact equality, which is the strongest statement the counter can
        // make and cannot be satisfied by a rescan. The MPEG-audio probe
        // *does* scan, so it costs one pass plus up to one probe per byte
        // of the single access unit it examined; its bound stays an
        // inequality (ACCESS_UNITS² / 2 would be ~80 000).
        if stream_type == STREAM_TYPE_AVC {
            assert_eq!(
                probes, ACCESS_UNITS as u64,
                "the H.264 probe must make exactly one pass per access                      unit, never a backlog rescan: {probes} probes over                      {ACCESS_UNITS} access units"
            );
        } else {
            // An audio probe walks at most its own access unit plus the
            // bounded boundary tail, each byte at most twice: once in the
            // probe's own walk and (test builds) once more for the sync
            // the probe uses to re-read a frame's header. A backlog rescan
            // by contrast costs ~ACCESS_UNITS²/2.
            let bound = ACCESS_UNITS as u64
                * 2
                * (1 + AU_BYTES as u64 + AUDIO_PROBE_BOUNDARY_BYTES as u64);
            assert!(
                probes <= bound,
                "stream_type {stream_type:#04X}: {probes} probes over                      {ACCESS_UNITS} access units of {AU_BYTES} bytes — bound is                      {bound}; a quadratic rescan is ~{}",
                (ACCESS_UNITS as u64).pow(2) / 2
            );
        }
    }
}

// ── r04-W51 review: parameter-set tracking, not a one-AU snapshot ───────

/// Build a TS carrying one AVC PID whose access units are exactly the
/// `aus` given, each in its own PES packet, preceded by a PAT/PMT and the
/// resync bootstrap. Returns the bytes and the PID used.
fn avc_ts_over(aus: &[Vec<u8>]) -> Vec<u8> {
    let mut cc = 0u8;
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
    for (i, au) in aus.iter().enumerate() {
        let pes = pes_packet(
            ES_STREAM_ID_VIDEO,
            i as i64 * 3600,
            Some(i as i64 * 3600),
            au,
        );
        let packets = pes_packets(ES_PID_UNDER_TEST, cc, &pes);
        cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
        input.extend_from_slice(&packets);
    }
    input
}

/// The `TrackUpdated` width a TS produces, if any.
fn updated_avc_width(bytes: &[u8]) -> Option<u16> {
    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(bytes).expect("valid timing");
    demux.finish().expect("valid timing");
    std::iter::from_fn(|| demux.poll_event()).find_map(|e| match e {
        DemuxEvent::TrackUpdated(spec) => match spec.config {
            CodecConfig::Avc { width, .. } => Some(width),
            _ => None,
        },
        _ => None,
    })
}

/// A two-program multiplex where **program A**'s PCR PID signals a
/// time-base discontinuity. Program B's timeline must be completely
/// untouched: §2.4.3.5 scopes the indicator to "the associated program"
/// (the one whose PCR_PID carries it), so a rebase that reached every
/// stream in the demux would corrupt an unrelated service (r04-W50
/// review — the first attempt marked every stream across every program).
#[test]
fn signalled_discontinuity_is_scoped_to_the_signalling_program() {
    /// Program A: PMT PID, ES PIDs (the first is also its PCR PID),
    /// program_number.
    const A_PMT: Pid = Pid::from_const(0x1000);
    const A_ES: Pid = Pid::from_const(0x1100);
    /// Program A's second elementary stream (audio).
    const A_ES2: Pid = Pid::from_const(0x1101);
    /// Program B: likewise.
    const B_PMT: Pid = Pid::from_const(0x1001);
    const B_ES: Pid = Pid::from_const(0x1200);
    /// Program numbers for the two PAT entries.
    const A_PROGRAM: u16 = 1;
    const B_PROGRAM: u16 = 2;
    /// Frame period, 90 kHz ticks (25 fps).
    const FRAME_PERIOD: i64 = 3600;
    /// Frames per base, per program.
    const FRAMES: i64 = 8;
    /// Program A's second base — well *below* its first, so it needs a lift.
    const A_BASE_B: i64 = 40_000;
    /// Both programs' first base.
    const BASE_A: i64 = 900_000;

    let annexb = real_annexb_frames();

    let mut cc = 0u8;
    let mut input = Vec::new();
    for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
        input.extend_from_slice(&null_packet());
    }
    // One PAT listing both programs.
    let mut pat = Vec::new();
    for (program, pmt_pid) in [(A_PROGRAM, A_PMT), (B_PROGRAM, B_PMT)] {
        pat.extend_from_slice(&program.to_be_bytes());
        pat.extend_from_slice(&(0xE000 | pmt_pid.value()).to_be_bytes());
    }
    input.extend_from_slice(&psi_section_packets_for(
        PAT_PID_UNDER_TEST,
        0,
        TABLE_ID_PAT,
        0,
        &pat,
    ));
    // Program A carries *two* elementary streams (video + audio) and the
    // video PID is its PCR_PID: both must be rebased by A's discontinuity,
    // while program B's single stream is untouched (r04-W50 review).
    input.extend_from_slice(&psi_section_packets_for(
        A_PMT,
        0,
        TABLE_ID_PMT,
        A_PROGRAM,
        &pmt_body_two_es_with_pcr_pid(A_ES, STREAM_TYPE_AVC, A_ES2, STREAM_TYPE_AVC, A_ES),
    ));
    input.extend_from_slice(&psi_section_packets_for(
        B_PMT,
        0,
        TABLE_ID_PMT,
        B_PROGRAM,
        &pmt_body_with_pcr_pid(B_ES, STREAM_TYPE_AVC, B_ES),
    ));
    let push_au = |input: &mut Vec<u8>, cc: &mut u8, pid: Pid, au: &[u8], dts: i64| {
        let wire = dts.rem_euclid(1i64 << 33) as u64;
        let pes = pes_packet(ES_STREAM_ID_VIDEO, wire as i64, Some(wire as i64), au);
        let packets = pes_packets(pid, *cc, &pes);
        *cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
        input.extend_from_slice(&packets);
    };

    // Program A: base 1, then a signalled discontinuity on its PCR PID,
    // then base 2 (below base 1).
    for i in 0..FRAMES {
        let au = annexb[(i as usize) % annexb.len()].clone();
        push_au(&mut input, &mut cc, A_ES, &au, BASE_A + i * FRAME_PERIOD);
    }
    {
        let mut pkt = [0xFFu8; TS_PACKET_SIZE];
        pkt[0] = 0x47;
        pkt[1] = (A_ES.value() >> 8) as u8 & PID_HI_MASK;
        pkt[2] = (A_ES.value() & 0xFF) as u8;
        pkt[3] = 0x20 | (cc & 0x0F); // AFC=10: adaptation field only
        pkt[4] = 8;
        pkt[5] = 0x80; // discontinuity_indicator
        input.extend_from_slice(&pkt);
        cc = cc.wrapping_add(1);
    }
    for i in 0..FRAMES {
        let au = annexb[(i as usize) % annexb.len()].clone();
        push_au(&mut input, &mut cc, A_ES, &au, A_BASE_B + i * FRAME_PERIOD);
    }
    // Program A's *second* elementary stream: its own timeline with the
    // same base change, so the rebase must reach every stream of the
    // program, not just the PID that carried the indicator.
    for i in 0..FRAMES * 2 {
        let au = annexb[(i as usize) % annexb.len()].clone();
        let dts = if i < FRAMES {
            BASE_A + i * FRAME_PERIOD
        } else {
            A_BASE_B + (i - FRAMES) * FRAME_PERIOD
        };
        push_au(&mut input, &mut cc, A_ES2, &au, dts);
    }
    // Program B: one base, no discontinuity at all.
    for i in 0..FRAMES * 2 {
        let au = annexb[(i as usize) % annexb.len()].clone();
        push_au(&mut input, &mut cc, B_ES, &au, BASE_A + i * FRAME_PERIOD);
    }

    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&input).expect("valid timing");
    demux.finish().expect("valid timing");
    let events: Vec<DemuxEvent> = std::iter::from_fn(|| demux.poll_event()).collect();
    let ids: BTreeMap<TrackId, Pid> = events
        .iter()
        .filter_map(|e| match e {
            DemuxEvent::TrackAdded(spec) => spec.source_pid.map(|pid| (spec.track_id, pid)),
            _ => None,
        })
        .collect();
    let mut samples_by_pid: BTreeMap<Pid, Vec<i64>> = BTreeMap::new();
    for event in &events {
        if let DemuxEvent::Sample { track_id, sample } = event
            && let Some(pid) = ids.get(track_id)
            && let Some(dts) = sample.timing.and_then(|t| t.dts())
        {
            samples_by_pid
                .entry(Pid::try_new((*pid).value()).expect("pid fits the 13-bit field"))
                .or_default()
                .push(dts);
        }
    }
    let a_dts = samples_by_pid
        .get(&A_ES)
        .cloned()
        .expect("program A's video PID must deliver samples");
    let b_dts = samples_by_pid
        .get(&B_ES)
        .cloned()
        .expect("program B must deliver samples");

    assert!(
        b_dts.len() >= FRAMES as usize,
        "program B must deliver its samples, got {}",
        b_dts.len()
    );
    // Program B's timeline must be exactly what it would be without any
    // discontinuity: the declared base, advancing by one frame period.
    let expected: Vec<i64> = (0..FRAMES * 2).map(|i| BASE_A + i * FRAME_PERIOD).collect();
    let got: Vec<i64> = b_dts.iter().copied().take(expected.len()).collect();
    assert_eq!(
        got, expected,
        "program B's dts must be untouched by program A's signalled              discontinuity"
    );
    // And program A did get rebased — on *both* of its elementary streams,
    // so the test is not vacuous and the scope is not accidentally
    // narrowed to the PID that happened to carry the indicator.
    let a_steps: Vec<i64> = a_dts.windows(2).map(|w| w[1] - w[0]).collect();
    assert!(
        !a_steps.is_empty() && a_steps.iter().all(|&d| d > 0),
        "program A's video timeline must be strictly increasing across its              discontinuity: {a_dts:?}"
    );
    let a2 = samples_by_pid
        .get(&A_ES2)
        .expect("program A's second elementary stream must deliver samples");
    let a2_steps: Vec<i64> = a2.windows(2).map(|w| w[1] - w[0]).collect();
    assert!(
        !a2_steps.is_empty() && a2_steps.iter().all(|&d| d > 0),
        "program A's *second* PID must be rebased by the discontinuity on              its PCR_PID too: {a2:?}"
    );
}

/// A signalled splice lifts every stream of the program by one common
/// offset, so the new time base's own A/V skew survives it: lifting each PID
/// independently to "last emitted + one period" erased whatever skew the new
/// base carried and replaced it with the old base's.
#[test]
fn splice_lift_is_common_to_the_program_so_new_base_av_skew_survives() {
    const PMT: Pid = Pid::from_const(0x1000);
    const ES1: Pid = Pid::from_const(0x1100);
    const ES2: Pid = Pid::from_const(0x1101);
    const PROGRAM: u16 = 1;
    const FRAME_PERIOD: i64 = 3600;
    const FRAMES: i64 = 8;
    const BASE_A: i64 = 900_000;
    const BASE_B: i64 = 40_000;
    /// The second stream's offset from the first within the new base, and
    /// zero within the old one.
    const NEW_BASE_SKEW: i64 = 1800;

    let annexb = real_annexb_frames();
    let mut cc = 0u8;
    let mut input = Vec::new();
    for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
        input.extend_from_slice(&null_packet());
    }
    let mut pat = Vec::new();
    pat.extend_from_slice(&PROGRAM.to_be_bytes());
    pat.extend_from_slice(&(0xE000 | PMT.value()).to_be_bytes());
    input.extend_from_slice(&psi_section_packets_for(
        PAT_PID_UNDER_TEST,
        0,
        TABLE_ID_PAT,
        0,
        &pat,
    ));
    input.extend_from_slice(&psi_section_packets_for(
        PMT,
        0,
        TABLE_ID_PMT,
        PROGRAM,
        &pmt_body_two_es_with_pcr_pid(ES1, STREAM_TYPE_AVC, ES2, STREAM_TYPE_AVC, ES1),
    ));
    let push_au = |input: &mut Vec<u8>, cc: &mut u8, pid: Pid, au: &[u8], dts: i64| {
        let pes = pes_packet(ES_STREAM_ID_VIDEO, dts, Some(dts), au);
        let packets = pes_packets(pid, *cc, &pes);
        *cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
        input.extend_from_slice(&packets);
    };

    let mut cc2 = 0u8;
    for i in 0..FRAMES {
        let au = annexb[(i as usize) % annexb.len()].clone();
        push_au(&mut input, &mut cc, ES1, &au, BASE_A + i * FRAME_PERIOD);
        push_au(&mut input, &mut cc2, ES2, &au, BASE_A + i * FRAME_PERIOD);
    }
    let mut pkt = [0xFFu8; TS_PACKET_SIZE];
    pkt[0] = 0x47;
    pkt[1] = (ES1.value() >> 8) as u8 & PID_HI_MASK;
    pkt[2] = (ES1.value() & 0xFF) as u8;
    pkt[3] = 0x20 | (cc & 0x0F);
    pkt[4] = 8;
    pkt[5] = 0x80;
    input.extend_from_slice(&pkt);
    cc = cc.wrapping_add(1);
    for i in 0..FRAMES {
        let au = annexb[(i as usize) % annexb.len()].clone();
        push_au(&mut input, &mut cc, ES1, &au, BASE_B + i * FRAME_PERIOD);
    }
    for i in 0..FRAMES {
        let au = annexb[(i as usize) % annexb.len()].clone();
        push_au(
            &mut input,
            &mut cc2,
            ES2,
            &au,
            BASE_B + NEW_BASE_SKEW + i * FRAME_PERIOD,
        );
    }

    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&input).expect("valid timing");
    demux.finish().expect("valid timing");
    let events: Vec<DemuxEvent> = std::iter::from_fn(|| demux.poll_event()).collect();
    let ids: BTreeMap<TrackId, Pid> = events
        .iter()
        .filter_map(|e| match e {
            DemuxEvent::TrackAdded(spec) => spec.source_pid.map(|pid| (spec.track_id, pid)),
            _ => None,
        })
        .collect();
    let mut by_pid: BTreeMap<Pid, Vec<i64>> = BTreeMap::new();
    for event in &events {
        if let DemuxEvent::Sample { track_id, sample } = event
            && let Some(pid) = ids.get(track_id)
            && let Some(dts) = sample.timing.and_then(|t| t.dts())
        {
            by_pid.entry(*pid).or_default().push(dts);
        }
    }
    let first = by_pid.get(&ES1).expect("ES1 samples");
    let second = by_pid.get(&ES2).expect("ES2 samples");
    let n = FRAMES as usize;
    assert!(first.len() > n && second.len() > n, "{first:?} {second:?}");
    assert!(second.windows(2).all(|w| w[1] > w[0]), "{second:?}");
    assert_eq!(
        second[n] - first[n],
        NEW_BASE_SKEW,
        "the new base's A/V skew must survive the splice: ES1 {first:?} ES2 {second:?}"
    );
}

/// The splice offset belongs to the programme's clock, so a stream whose
/// first stamp arrives after the discontinuity takes it too: its skew to
/// its siblings is the one the new base carries.
#[test]
fn a_stream_first_stamped_after_a_splice_takes_the_programmes_lift() {
    const PMT: Pid = Pid::from_const(0x1000);
    const ES1: Pid = Pid::from_const(0x1100);
    const ES2: Pid = Pid::from_const(0x1101);
    const PROGRAM: u16 = 1;
    const FRAME_PERIOD: i64 = 3600;
    const FRAMES: i64 = 8;
    const BASE_A: i64 = 900_000;
    const BASE_B: i64 = 40_000;
    const NEW_BASE_SKEW: i64 = 1800;

    let annexb = real_annexb_frames();
    let mut cc = 0u8;
    let mut input = Vec::new();
    for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
        input.extend_from_slice(&null_packet());
    }
    let mut pat = Vec::new();
    pat.extend_from_slice(&PROGRAM.to_be_bytes());
    pat.extend_from_slice(&(0xE000 | PMT.value()).to_be_bytes());
    input.extend_from_slice(&psi_section_packets_for(
        PAT_PID_UNDER_TEST,
        0,
        TABLE_ID_PAT,
        0,
        &pat,
    ));
    input.extend_from_slice(&psi_section_packets_for(
        PMT,
        0,
        TABLE_ID_PMT,
        PROGRAM,
        &pmt_body_two_es_with_pcr_pid(ES1, STREAM_TYPE_AVC, ES2, STREAM_TYPE_AVC, ES1),
    ));
    let push_au = |input: &mut Vec<u8>, cc: &mut u8, pid: Pid, au: &[u8], dts: i64| {
        let pes = pes_packet(ES_STREAM_ID_VIDEO, dts, Some(dts), au);
        let packets = pes_packets(pid, *cc, &pes);
        *cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
        input.extend_from_slice(&packets);
    };
    for i in 0..FRAMES {
        let au = annexb[(i as usize) % annexb.len()].clone();
        push_au(&mut input, &mut cc, ES1, &au, BASE_A + i * FRAME_PERIOD);
    }
    let mut pkt = [0xFFu8; TS_PACKET_SIZE];
    pkt[0] = 0x47;
    pkt[1] = (ES1.value() >> 8) as u8 & PID_HI_MASK;
    pkt[2] = (ES1.value() & 0xFF) as u8;
    pkt[3] = 0x20 | (cc & 0x0F);
    pkt[4] = 8;
    pkt[5] = 0x80;
    input.extend_from_slice(&pkt);
    cc = cc.wrapping_add(1);
    for i in 0..FRAMES {
        let au = annexb[(i as usize) % annexb.len()].clone();
        push_au(&mut input, &mut cc, ES1, &au, BASE_B + i * FRAME_PERIOD);
    }
    let mut cc2 = 0u8;
    for i in 0..FRAMES {
        let au = annexb[(i as usize) % annexb.len()].clone();
        push_au(
            &mut input,
            &mut cc2,
            ES2,
            &au,
            BASE_B + NEW_BASE_SKEW + i * FRAME_PERIOD,
        );
    }

    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&input).expect("valid timing");
    demux.finish().expect("valid timing");
    let events: Vec<DemuxEvent> = std::iter::from_fn(|| demux.poll_event()).collect();
    let ids: BTreeMap<TrackId, Pid> = events
        .iter()
        .filter_map(|e| match e {
            DemuxEvent::TrackAdded(spec) => spec.source_pid.map(|pid| (spec.track_id, pid)),
            _ => None,
        })
        .collect();
    let mut by_pid: BTreeMap<Pid, Vec<i64>> = BTreeMap::new();
    for event in &events {
        if let DemuxEvent::Sample { track_id, sample } = event
            && let Some(pid) = ids.get(track_id)
            && let Some(dts) = sample.timing.and_then(|t| t.dts())
        {
            by_pid.entry(*pid).or_default().push(dts);
        }
    }
    let first = by_pid.get(&ES1).expect("ES1 samples");
    let late = by_pid.get(&ES2).expect("ES2 samples");
    let n = FRAMES as usize;
    assert!(first.len() > n && !late.is_empty(), "{first:?} {late:?}");
    assert_eq!(
        late[0] - first[n],
        NEW_BASE_SKEW,
        "a stream stamped after the splice keeps the new base's skew: ES1 {first:?} ES2 {late:?}"
    );
}

/// Real Annex-B H.264 access units from the committed `h264-aac.ts`
/// capture: the first sample carries the SPS/PPS, so a track resolves on
/// the first one fed. Reused by every test that needs a decodable video
/// elementary stream without hand-rolling one.
fn real_annexb_frames() -> Vec<Vec<u8>> {
    let mut path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.push("..");
    path.push("fixtures");
    path.push("ts");
    path.push("h264-aac.ts");
    let source =
        std::fs::read(&path).unwrap_or_else(|e| panic!("read fixture {}: {e}", path.display()));
    let media = crate::collect::media_from_ts(&source).expect("demux h264-aac.ts");
    let video = media
        .tracks
        .iter()
        .find(|t| matches!(t.config(), CodecConfig::Avc { .. }))
        .expect("h264-aac.ts has an AVC track");
    video
        .samples
        .iter()
        .map(|sample| {
            let mut au = Vec::new();
            for nal in broadcast_bitstream::annexb::iter_length_prefixed_nals(&sample.data)
                .expect("TsMuxStage writes valid NAL prefixes")
            {
                au.extend_from_slice(&[0x00, 0x00, 0x00, 0x01]);
                au.extend_from_slice(nal);
            }
            au
        })
        .collect()
}

/// A backward discontinuity with a **jittered** cadence. The earlier
/// attempt decided "old base vs new base" by exact equality
/// (`shortfall == 0`), which cadence jitter breaks: at 23.976 fps the frame
/// period alternates 3754/3753 ticks (90000/23.976 = 3753.75), so the old
/// base's last access unit lands a tick early or late and consumes the
/// `pending_rebase` flag — leaving the real new-base unit unrebase
/// (r04-W50 review). A backward move is the signal instead, because the old
/// base cannot produce one.
///
/// The timeline fed in is the *real* alternating cadence, not a synthetic
/// constant: that is the whole point, since a constant cadence cannot
/// reproduce the defect.
#[test]
fn jittered_cadence_backward_discontinuity_rebases() {
    /// 23.976 fps at 90 kHz: 3753.75 ticks, emitted as 3754/3753 —
    /// exactly what a real encoder hands out.
    const PERIODS: [i64; 2] = [3754, 3753];
    /// First time base.
    const BASE_A: i64 = 900_000;
    /// Second base: **below** the first, the ordinary splice shape.
    const BASE_B: i64 = 120_000;
    /// Access units per base — enough for the jitter to bite.
    const FRAMES: i64 = 30;

    let annexb = real_annexb_frames();
    let mut cc = 0u8;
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
        // The ES PID is the program's PCR_PID, so the indicator is carried
        // where §2.4.3.5 requires.
        &pmt_body_with_pcr_pid(ES_PID_UNDER_TEST, STREAM_TYPE_AVC, ES_PID_UNDER_TEST),
    ));

    let push = |input: &mut Vec<u8>, cc: &mut u8, au: &[u8], dts: i64| {
        let wire = dts.rem_euclid(1i64 << 33);
        let pes = pes_packet(ES_STREAM_ID_VIDEO, wire, Some(wire), au);
        let packets = pes_packets(ES_PID_UNDER_TEST, *cc, &pes);
        *cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
        input.extend_from_slice(&packets);
    };

    let mut dts = BASE_A;
    for i in 0..FRAMES * 2 {
        if i == FRAMES {
            let mut pkt = [0xFFu8; TS_PACKET_SIZE];
            pkt[0] = 0x47;
            pkt[1] = (ES_PID_UNDER_TEST.value() >> 8) as u8 & PID_HI_MASK;
            pkt[2] = (ES_PID_UNDER_TEST.value() & 0xFF) as u8;
            pkt[3] = 0x20 | (cc & 0x0F);
            pkt[4] = 8;
            pkt[5] = 0x80; // discontinuity_indicator
            input.extend_from_slice(&pkt);
            cc = cc.wrapping_add(1);
            dts = BASE_B;
        }
        let au = annexb[(i as usize) % annexb.len()].clone();
        push(&mut input, &mut cc, &au, dts);
        dts += PERIODS[(i as usize) % PERIODS.len()];
    }

    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&input).expect("valid timing");
    demux.finish().expect("valid timing");
    let events: Vec<DemuxEvent> = std::iter::from_fn(|| demux.poll_event()).collect();
    let got: Vec<i64> = events
        .iter()
        .filter_map(|e| match e {
            DemuxEvent::Sample { sample, .. } => sample.timing.and_then(|t| t.dts()),
            _ => None,
        })
        .collect();
    assert!(
        got.len() >= FRAMES as usize,
        "expected the access units of both bases, got {}",
        got.len()
    );
    let steps: Vec<i64> = got.windows(2).map(|w| w[1] - w[0]).collect();
    assert!(
        steps.iter().all(|&d| d > 0),
        "dts must be strictly increasing across a jittered discontinuity;              dts={got:?}"
    );
    // The seam continues the cadence: one nominal period, within the
    // jitter the input itself carries.
    let seam = steps
        .iter()
        .copied()
        .filter(|&d| d > PERIODS[1])
        .max()
        .unwrap_or(0);
    assert!(
        seam <= PERIODS[0] + 1,
        "the seam must continue the cadence (one period), not jump:              largest step {seam}, steps={steps:?}"
    );
    let repair: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            DemuxEvent::Damage(d) if d.kind() == DamageKind::TimelineRepaired => {
                d.location().media_time()
            }
            _ => None,
        })
        .collect();
    assert_eq!(repair.len(), 1, "one lifted seam, one report: {repair:?}");
    let applied = repair[0].end() - repair[0].start();
    assert!(
        applied > 0 && applied <= PERIODS[0] + 1,
        "the report states the step from the last emitted dts to the seam's first, \
         one period forward, not the lift ({}): {applied}",
        BASE_A - BASE_B
    );
}

/// An 8-second forward splice must **not** become the frame period. The
/// first estimator accepted any step up to ten seconds, so a splice sat
/// inside the window and was then used as the constant period for every
/// unstamped access unit after it — stretching them all out by 8 seconds
/// (r04-W48/W50 review). The window is now a median of the last few steps
/// and its ceiling is one second.
#[test]
fn an_eight_second_splice_does_not_become_the_frame_period() {
    /// Frame period, 90 kHz ticks (25 fps).
    const FRAME_PERIOD: i64 = 3600;
    /// A splice far longer than any real frame period, and longer than the
    /// one-second ceiling.
    const SPLICE: i64 = 8 * 90_000;
    /// Stamped frames before the splice.
    const STAMPED: i64 = 8;
    /// Forced frame-rate PES packets after the splice — the frames whose
    /// duration the interpolator would stretch if the splice were adopted.
    const UNSTAMPED: usize = 4;

    let annexb = real_annexb_frames();
    let mut cc = 0u8;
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

    let push = |input: &mut Vec<u8>, cc: &mut u8, au: &[u8], dts: Option<i64>| {
        let pes = match dts {
            Some(d) => {
                let wire = d.rem_euclid(1i64 << 33);
                pes_packet(ES_STREAM_ID_VIDEO, wire, Some(wire), au)
            }
            None => pes_packet_untimed(ES_STREAM_ID_VIDEO, au),
        };
        let packets = pes_packets(ES_PID_UNDER_TEST, *cc, &pes);
        *cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
        input.extend_from_slice(&packets);
    };

    // A regular cadence, then a *run* of 8-second steps — enough of them
    // that even a median of the window is dominated by the splice, which is
    // exactly what the one-second ceiling exists to reject.
    for i in 0..STAMPED {
        let au = annexb[(i as usize) % annexb.len()].clone();
        push(&mut input, &mut cc, &au, Some(90_000 + i * FRAME_PERIOD));
    }
    let mut at = 90_000 + (STAMPED - 1) * FRAME_PERIOD + SPLICE;
    for i in 0..6usize {
        let au = annexb[i % annexb.len()].clone();
        push(&mut input, &mut cc, &au, Some(at));
        at += SPLICE;
    }
    let after_splice = at - SPLICE;
    for i in 1..=UNSTAMPED {
        let au = annexb[i % annexb.len()].clone();
        push(&mut input, &mut cc, &au, None);
    }

    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&input).expect("valid timing");
    demux.finish().expect("valid timing");
    let dts: Vec<i64> = std::iter::from_fn(|| demux.poll_event())
        .filter_map(|e| match e {
            DemuxEvent::Sample { sample, .. } => sample.timing.and_then(|t| t.dts()),
            _ => None,
        })
        .collect();
    // The unstamped frames must be spaced by the *measured* frame period,
    // not by the splice.
    let tail: Vec<i64> = dts.iter().copied().filter(|&d| d > after_splice).collect();
    assert!(
        tail.len() >= UNSTAMPED - 1,
        "expected the unstamped frames to be delivered, got {dts:?}"
    );
    let steps: Vec<i64> = tail.windows(2).map(|w| w[1] - w[0]).collect();
    assert!(
        steps.iter().all(|&d| d == FRAME_PERIOD),
        "the splice must not become the frame period: steps={steps:?}              (an adopted 8-second period would give {SPLICE})"
    );
}

/// A **bounded** PES that stops short of its declared length is dropped at
/// `finish()` too, not just mid-stream: end of input is not evidence that
/// the missing bytes were never needed (r04-W49 review).
#[test]
fn truncated_final_bounded_pes_is_dropped_at_flush() {
    /// A payload long enough to need two TS packets, so the declared
    /// length can be left unmet.
    const BODY: usize = 300;
    let au: Vec<u8> = (0..BODY).map(|i| (i & 0xFF) as u8).collect();
    let pes = untimed_pes(ES_STREAM_ID_PRIVATE_DATA, &au);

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
        &pmt_body(ES_PID_UNDER_TEST, STREAM_TYPE_PES_PRIVATE),
    ));
    // Only the first of the unit's two packets: the declared length is
    // never reached, and nothing follows to complete it.
    let packets = pes_packets(ES_PID_UNDER_TEST, 0, &pes);
    assert_eq!(
        packets.len(),
        2 * TS_PACKET_SIZE,
        "the unit spans two packets"
    );
    input.extend_from_slice(&packets[..TS_PACKET_SIZE]);

    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&input).expect("valid timing");
    demux.finish().expect("valid timing");
    let samples = std::iter::from_fn(|| demux.poll_event())
        .filter(|e| matches!(e, DemuxEvent::Sample { .. }))
        .count();
    assert_eq!(
        samples, 0,
        "a bounded PES that never reached its declared length must not be              delivered by finish()"
    );
}

/// A discontinuity that coincides with the 33-bit wrap. Base A ends at raw
/// `2^33 - 3*3600`; the indicator signals a new base whose first raw stamp
/// is `1000` — just past the wrap, and *continuing* the old base once the
/// 33-bit unroll is applied. Reading the raw number instead of the unrolled
/// one makes that look like a jump backwards by nearly the whole modulus,
/// so the lift is inflated by ~2³³ and the timeline runs away
/// (r04-W50 review; the earlier round claimed this was untestable).
///
/// The assertion is exact: every step stays one frame period — across the
/// wrap and across the signalled seam alike.
#[test]
fn wrap_coincident_discontinuity_keeps_one_frame_period_steps() {
    /// Frame period, 90 kHz ticks.
    const FRAME_PERIOD: i64 = 3600;
    /// Frames in base A.
    const FRAMES_A: i64 = 3;
    /// The 33-bit clock modulus.
    const WRAP: i64 = 1i64 << 33;
    /// Base A's anchor: its last stamp is exactly one period short of the
    /// wrap.
    const BASE_A: i64 = WRAP - (FRAMES_A + 1) * FRAME_PERIOD;
    /// Base A's last raw (= unrolled) stamp.
    const A_LAST: i64 = BASE_A + (FRAMES_A - 1) * FRAME_PERIOD;
    /// Base B's first raw stamp. On the wire it is a small number just
    /// past zero; unrolled, `BASE_B + WRAP` is exactly one frame period
    /// after base A's last stamp, so the honest timeline is a perfectly
    /// regular cadence across the wrap.
    const BASE_B: i64 = BASE_A + FRAMES_A * FRAME_PERIOD - WRAP;

    let annexb = real_annexb_frames();
    let mut cc = 0u8;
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

    let push = |input: &mut Vec<u8>, cc: &mut u8, au: &[u8], raw: i64| {
        let wire = raw.rem_euclid(WRAP);
        let pes = pes_packet(ES_STREAM_ID_VIDEO, wire, Some(wire), au);
        let packets = pes_packets(ES_PID_UNDER_TEST, *cc, &pes);
        *cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
        input.extend_from_slice(&packets);
    };

    // Base A, ending one frame period short of the wrap.
    for i in 0..FRAMES_A {
        let au = annexb[(i as usize) % annexb.len()].clone();
        push(&mut input, &mut cc, &au, BASE_A + i * FRAME_PERIOD);
    }
    // The signalled discontinuity, at the wrap.
    {
        let mut pkt = [0xFFu8; TS_PACKET_SIZE];
        pkt[0] = 0x47;
        pkt[1] = (ES_PID_UNDER_TEST.value() >> 8) as u8 & PID_HI_MASK;
        pkt[2] = (ES_PID_UNDER_TEST.value() & 0xFF) as u8;
        pkt[3] = 0x20 | (cc & 0x0F);
        pkt[4] = 8;
        pkt[5] = 0x80; // discontinuity_indicator
        input.extend_from_slice(&pkt);
        cc = cc.wrapping_add(1);
    }
    // Base B: raw stamps just past zero, i.e. unrolled one frame past base
    // A's last stamp.
    for i in 0..FRAMES_A + 2 {
        let au = annexb[((FRAMES_A + i) as usize) % annexb.len()].clone();
        push(&mut input, &mut cc, &au, BASE_B + i * FRAME_PERIOD);
    }

    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&input).expect("valid timing");
    demux.finish().expect("valid timing");
    let dts: Vec<i64> = std::iter::from_fn(|| demux.poll_event())
        .filter_map(|e| match e {
            DemuxEvent::Sample { sample, .. } => sample.timing.and_then(|t| t.dts()),
            _ => None,
        })
        .collect();
    assert!(
        dts.len() >= (FRAMES_A + 2) as usize,
        "expected the access units of both bases, got {}",
        dts.len()
    );
    let steps: Vec<i64> = dts.windows(2).map(|w| w[1] - w[0]).collect();
    assert!(
        steps.iter().all(|&d| d == FRAME_PERIOD),
        "every step must stay exactly one frame period across the wrap and              the seam; dts={dts:?} steps={steps:?}"
    );
    // The absolute values also pin the *unroll*: base B's raw stamps are
    // near zero, so a demux that did not unroll across the wrap would place
    // them ~2^33 below base A instead of continuing it.
    let first_of_b = dts[dts.len() - (FRAMES_A as usize + 2)];
    assert!(
        first_of_b > A_LAST && first_of_b - A_LAST < 2 * FRAME_PERIOD,
        "base B must continue base A across the wrap, not restart near zero:              first_of_b={first_of_b} last_of_a={A_LAST}"
    );
}

/// A **forward** jump at a signalled discontinuity must not be collapsed.
/// Round 2 computed `wanted - next` and added it even when negative, so a
/// legitimate forward splice — the new base starting well *ahead* — was
/// pulled back to a single frame period, destroying the real gap
/// (r04-W50 review).
#[test]
fn forward_jump_at_a_signalled_discontinuity_is_not_collapsed() {
    /// Frame period.
    const FRAME_PERIOD: i64 = 3600;
    /// Frames in the first base.
    const FRAMES: i64 = 6;
    /// The first base.
    const BASE_A: i64 = 900_000;
    /// The new base: a full 8 seconds **ahead** of the first's last stamp.
    const FORWARD_JUMP: i64 = 8 * 90_000;

    let annexb = real_annexb_frames();
    let mut cc = 0u8;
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

    let push = |input: &mut Vec<u8>, cc: &mut u8, au: &[u8], dts: i64| {
        let wire = dts.rem_euclid(1i64 << 33);
        let pes = pes_packet(ES_STREAM_ID_VIDEO, wire, Some(wire), au);
        let packets = pes_packets(ES_PID_UNDER_TEST, *cc, &pes);
        *cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
        input.extend_from_slice(&packets);
    };
    for i in 0..FRAMES {
        let au = annexb[(i as usize) % annexb.len()].clone();
        push(&mut input, &mut cc, &au, BASE_A + i * FRAME_PERIOD);
    }
    let base_b = BASE_A + (FRAMES - 1) * FRAME_PERIOD + FORWARD_JUMP;
    {
        let mut pkt = [0xFFu8; TS_PACKET_SIZE];
        pkt[0] = 0x47;
        pkt[1] = (ES_PID_UNDER_TEST.value() >> 8) as u8 & PID_HI_MASK;
        pkt[2] = (ES_PID_UNDER_TEST.value() & 0xFF) as u8;
        pkt[3] = 0x20 | (cc & 0x0F);
        pkt[4] = 8;
        pkt[5] = 0x80;
        input.extend_from_slice(&pkt);
        cc = cc.wrapping_add(1);
    }
    for i in 0..FRAMES {
        let au = annexb[(i as usize) % annexb.len()].clone();
        push(&mut input, &mut cc, &au, base_b + i * FRAME_PERIOD);
    }

    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&input).expect("valid timing");
    demux.finish().expect("valid timing");
    let dts: Vec<i64> = std::iter::from_fn(|| demux.poll_event())
        .filter_map(|e| match e {
            DemuxEvent::Sample { sample, .. } => sample.timing.and_then(|t| t.dts()),
            _ => None,
        })
        .collect();
    assert!(dts.len() >= 2, "expected samples from both bases");
    let steps: Vec<i64> = dts.windows(2).map(|w| w[1] - w[0]).collect();
    let seam = steps
        .iter()
        .copied()
        .find(|&d| d > FRAME_PERIOD)
        .unwrap_or_else(|| {
            panic!("the forward jump must survive as a large step, got {steps:?}")
        });
    assert!(
        seam >= FORWARD_JUMP,
        "a forward jump of {FORWARD_JUMP} ticks must not be collapsed to              {seam}; the offset must never be reduced"
    );
    assert!(
        steps.iter().all(|&d| d > 0),
        "and the timeline must still be strictly increasing: {steps:?}"
    );
}

/// Real SPS/PPS bytes from a committed capture: the fixture's own first
/// access unit carries them, and they decode to a known geometry used as
/// the oracle below.
fn real_avc_parameter_sets() -> (Vec<u8>, Vec<u8>, u16) {
    let mut path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.push("..");
    path.push("fixtures");
    path.push("ts");
    path.push("h264-aac.ts");
    let source =
        std::fs::read(&path).unwrap_or_else(|e| panic!("read fixture {}: {e}", path.display()));
    let media = crate::collect::media_from_ts(&source).expect("demux h264-aac.ts");
    let video = media
        .tracks
        .iter()
        .find(|t| matches!(t.config(), CodecConfig::Avc { .. }))
        .expect("h264-aac.ts has an AVC track");
    let width = match video.config() {
        CodecConfig::Avc { width, .. } => *width,
        _ => unreachable!(),
    };
    let first = &video.samples[0].data;
    let nals = broadcast_bitstream::annexb::iter_length_prefixed_nals(first)
        .expect("TsMuxStage writes valid NAL prefixes");
    let sps = nals
        .iter()
        .find(|n| (n[0] & NAL_TYPE_MASK) == AVC_NAL_SPS)
        .expect("the first access unit carries an SPS");
    let pps = nals
        .iter()
        .find(|n| (n[0] & NAL_TYPE_MASK) == AVC_NAL_PPS)
        .expect("the first access unit carries a PPS");
    (sps.to_vec(), pps.to_vec(), width)
}

/// Annex-B access unit from the given NALs.
fn annexb_au(nals: &[&[u8]]) -> Vec<u8> {
    let mut au = Vec::new();
    for nal in nals {
        au.extend_from_slice(&[0x00, 0x00, 0x00, 0x01]);
        au.extend_from_slice(nal);
    }
    au
}

/// An access unit carrying **only** a slice NAL: no parameter sets at all,
/// which is how the tail of a real stream looks between keyframes.
fn slice_only_au(tag: u8) -> Vec<u8> {
    annexb_au(&[&[0x65, 0x88, 0x84, tag]])
}

/// The anti-spam half of item 5, first case: an encoder that repeats the
/// identical SPS+PPS in its first access unit and then sends slice-only
/// access units must produce exactly one `TrackUpdated` set — none.
///
/// The first attempt compared the parameter sets of a *single* access unit
/// against a snapshot seeded from the backlog's last one, so the very next
/// slice-only access unit (no parameter sets at all) compared unequal and
/// raised a spurious event.
#[test]
fn parameter_sets_in_one_access_unit_then_slices_emit_no_update() {
    let (sps, pps, width) = real_avc_parameter_sets();
    let mut aus = vec![annexb_au(&[&sps, &pps, &[0x65, 0x88, 0x84, 0x01]])];
    for i in 0..4u8 {
        aus.push(slice_only_au(i));
    }
    let bytes = avc_ts_over(&aus);

    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&bytes).expect("valid timing");
    demux.finish().expect("valid timing");
    let added_width = std::iter::from_fn(|| demux.poll_event()).find_map(|e| match e {
        DemuxEvent::TrackAdded(spec) => match spec.config {
            CodecConfig::Avc { width, .. } => Some(width),
            _ => None,
        },
        _ => None,
    });
    assert_eq!(
        added_width,
        Some(width),
        "the track must resolve from the parameter sets in the first access unit"
    );
    assert_eq!(
        updated_avc_width(&bytes),
        None,
        "slice-only access units carry no parameter sets, so nothing changed; a per-access-unit comparison raised a spurious TrackUpdated here"
    );
}

/// Second case: SPS and PPS arriving in *separate* access units (which real
/// encoders do) must not read as a change either — the sets are tracked
/// separately and each is only "new" once.
#[test]
fn parameter_sets_split_across_access_units_emit_no_update() {
    let (sps, pps, width) = real_avc_parameter_sets();
    let aus = vec![
        annexb_au(&[&sps, &[0x65, 0x88, 0x84, 0x01]]),
        annexb_au(&[&pps, &[0x65, 0x88, 0x84, 0x02]]),
        slice_only_au(0x03),
    ];
    let bytes = avc_ts_over(&aus);
    assert_eq!(
        updated_avc_width(&bytes),
        None,
        "the PPS arriving one access unit after the SPS is not a change; a one-access-unit comparison reported one (and would have reported the SPS's access unit too). Track added at width {width}"
    );
}

/// And the real change: a *different* SPS mid-stream must raise exactly one
/// `TrackUpdated`, carrying the new geometry.
#[test]
fn a_changed_sps_raises_exactly_one_update() {
    let (sps, pps, _) = real_avc_parameter_sets();
    // A second, genuinely different SPS: the same bytes with the level_idc
    // byte altered is enough to be a different parameter set, but it must
    // still decode, so take a real SPS from another committed capture.
    let path = test_fixtures::path("ts/h264-two-resolutions.ts");
    let other =
        std::fs::read(&path).unwrap_or_else(|e| panic!("read fixture {}: {e}", path.display()));
    let media = crate::collect::media_from_ts(&other).expect("demux two-resolution fixture");
    let second_sps = media
        .tracks
        .iter()
        .filter(|t| matches!(t.config(), CodecConfig::Avc { .. }))
        .flat_map(|t| t.samples.iter())
        .flat_map(|s| {
            broadcast_bitstream::annexb::iter_length_prefixed_nals(&s.data)
                .unwrap_or_default()
                .into_iter()
                .filter(|n| (n[0] & NAL_TYPE_MASK) == AVC_NAL_SPS)
                .map(|n| n.to_vec())
                .collect::<Vec<_>>()
        })
        .find(|s| s.as_slice() != sps.as_slice())
        .expect("the two-resolution fixture carries a second, different SPS");
    assert_ne!(second_sps, sps, "the two SPS really differ");

    let aus = vec![
        annexb_au(&[&sps, &pps, &[0x65, 0x88, 0x84, 0x01]]),
        slice_only_au(0x02),
        annexb_au(&[&second_sps, &pps, &[0x65, 0x88, 0x84, 0x03]]),
        slice_only_au(0x04),
    ];
    let bytes = avc_ts_over(&aus);

    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&bytes).expect("valid timing");
    demux.finish().expect("valid timing");
    let updates: Vec<(u16, u16)> = std::iter::from_fn(|| demux.poll_event())
        .filter_map(|e| match e {
            DemuxEvent::TrackUpdated(spec) => match spec.config {
                CodecConfig::Avc { width, height, .. } => Some((width, height)),
                _ => None,
            },
            _ => None,
        })
        .collect();
    assert_eq!(
        updates.len(),
        1,
        "exactly one SPS change, so exactly one TrackUpdated: {updates:?}"
    );
    assert_ne!(
        updates[0],
        (0, 0),
        "the event must carry the newly-decoded geometry, not zeros"
    );
}

/// The discriminating case for the one-access-unit mistake: the SPS and the
/// PPS arrive in **separate** access units, and the per-access-unit
/// comparison treats the first of them (which carries no PPS at all) as a
/// change against the empty snapshot, then the second again. Tracking each
/// set on its own fires only on the real changes.
#[test]
fn parameter_sets_split_across_access_units_raise_exactly_one_update() {
    let (sps, pps, _) = real_avc_parameter_sets();
    // AU0: SPS only (carries the parameter set a decoder config needs, but
    // not the PPS yet). AU1: PPS only. AU2: a slice. AU3: a *different*
    // slice-only access unit.
    let aus = vec![
        annexb_au(&[&sps, &[0x65, 0x88, 0x84, 0x01]]),
        annexb_au(&[&[0x65, 0x88, 0x84, 0x02]]),
        annexb_au(&[&pps, &[0x65, 0x88, 0x84, 0x03]]),
        slice_only_au(0x04),
        slice_only_au(0x05),
    ];
    let bytes = avc_ts_over(&aus);

    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&bytes).expect("valid timing");
    demux.finish().expect("valid timing");
    let updates = std::iter::from_fn(|| demux.poll_event())
        .filter(|e| matches!(e, DemuxEvent::TrackUpdated(_)))
        .count();
    assert_eq!(
        updates, 0,
        "no parameter set ever changes value here — the SPS and the PPS just arrive in different access units — so nothing may be reported"
    );
}

/// The spurious-event case, precisely: a stream that alternates
/// "SPS+PPS" and "PPS only" access units (some encoders resend only the PPS
/// on a non-IDR keyframe). A per-access-unit snapshot loses the SPS during
/// the PPS-only units, so the next SPS+PPS unit *looks* like a change even
/// though the configuration is byte-for-byte the same — and because that
/// access unit does carry a complete set, the re-probe succeeds and the
/// spurious `TrackUpdated` is really emitted.
#[test]
fn alternating_parameter_set_carriage_emits_no_update() {
    let (sps, pps, _) = real_avc_parameter_sets();
    let mut aus = vec![annexb_au(&[&sps, &pps, &[0x65, 0x88, 0x84, 0x01]])];
    for i in 0..4u8 {
        // PPS-only…
        aus.push(annexb_au(&[&pps, &[0x65, 0x88, 0x84, i + 2]]));
        // …then the full set again, unchanged.
        aus.push(annexb_au(&[&sps, &pps, &[0x65, 0x88, 0x84, i + 10]]));
    }
    let bytes = avc_ts_over(&aus);
    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&bytes).expect("valid timing");
    demux.finish().expect("valid timing");
    let updates = std::iter::from_fn(|| demux.poll_event())
        .filter(|e| matches!(e, DemuxEvent::TrackUpdated(_)))
        .count();
    assert_eq!(
        updates, 0,
        "the configuration never changes, so no TrackUpdated may be raised; a per-access-unit snapshot loses the SPS during the PPS-only units and reports each following full set as a change"
    );
}

/// Rewrite a real H.264 PPS NAL so its `pic_parameter_set_id` (the first
/// `ue(v)` of the RBSP, H.264 §7.3.2.2) is `id`, keeping every later field
/// bit-for-bit: unescape, swap the leading `ue(v)`, drop the old
/// alignment, re-pad after the stop bit, re-escape (§7.4.1.1).
fn pps_with_id(pps: &[u8], id: u64) -> Vec<u8> {
    let rbsp = broadcast_bitstream::rbsp::unescape(&pps[1..]);
    let bits: Vec<bool> = rbsp
        .iter()
        .flat_map(|b| (0..8).rev().map(move |i| (b >> i) & 1 == 1))
        .collect();
    let zeros = bits.iter().take_while(|b| !**b).count();
    let rest = &bits[2 * zeros + 1..];
    let stop = rest.iter().rposition(|b| *b).expect("stop bit");
    let v = id + 1;
    let width = 64 - v.leading_zeros() as usize;
    let mut out_bits: Vec<bool> = vec![false; width - 1];
    out_bits.extend((0..width).rev().map(|i| (v >> i) & 1 == 1));
    out_bits.extend_from_slice(&rest[..=stop]);
    while !out_bits.len().is_multiple_of(8) {
        out_bits.push(false);
    }
    let mut out = vec![pps[0]];
    let mut zero_run = 0;
    for chunk in out_bits.chunks(8) {
        let byte = chunk.iter().fold(0u8, |a, b| (a << 1) | u8::from(*b));
        if zero_run >= 2 && byte <= 3 {
            out.push(3);
            zero_run = 0;
        }
        zero_run = if byte == 0 { zero_run + 1 } else { 0 };
        out.push(byte);
    }
    out
}

/// Three PPS NALs with DIFFERENT `pic_parameter_set_id`s 0, 1, 2 and
/// otherwise the real PPS's content (issue #1166: an encoder cycling
/// several PPS ids). `pps` must carry id 0 (the real capture's does).
fn rotating_pps_set(pps: &[u8]) -> Vec<Vec<u8>> {
    assert_eq!(pps_id(Codec::H264, pps), 0, "the real PPS is id 0");
    (0u64..3).map(|i| pps_with_id(pps, i)).collect()
}

#[test]
fn pps_with_id_helper_changes_only_the_id() {
    let (_, pps, _) = real_avc_parameter_sets();
    assert_eq!(pps_with_id(&pps, 0), pps, "id 0 reproduces the real PPS");
    for id in [1u64, 2, 3, 17, 255] {
        let v = pps_with_id(&pps, id);
        assert_eq!(pps_id(Codec::H264, &v), id);
        assert!(parameter_set_is_valid(NalCodec::Avc, &v));
    }
}

/// Updates + the whole event log (Debug lines) for `bytes` fed in `chunk`s.
fn events_chunked(bytes: &[u8], chunk: usize) -> (usize, Vec<String>) {
    let mut demux = StreamingTsDemux::new(test_limits());
    let mut log = Vec::new();
    let mut updates = 0;
    for c in bytes.chunks(chunk) {
        demux.feed(c).expect("valid timing");
        while let Some(e) = demux.poll_event() {
            if matches!(e, DemuxEvent::TrackUpdated(_)) {
                updates += 1;
            }
            log.push(format!("{e:?}"));
        }
    }
    demux.finish().expect("valid timing");
    while let Some(e) = demux.poll_event() {
        if matches!(e, DemuxEvent::TrackUpdated(_)) {
            updates += 1;
        }
        log.push(format!("{e:?}"));
    }
    (updates, log)
}

/// Issue #1166: an encoder carrying several PPS ids and re-sending them in a
/// rotating order (orf1 cycles three, one per access unit) must not raise a
/// `TrackUpdated` per rotation step. The old single "last seen PPS" slot
/// read every step as a change.
#[test]
fn rotating_pps_ids_emit_no_update_and_are_chunk_invariant() {
    let (sps, pps, _) = real_avc_parameter_sets();
    let set = rotating_pps_set(&pps);
    let mut aus = vec![annexb_au(&[&sps, &set[0], &[0x65, 0x88, 0x84, 0x01]])];
    for i in 0..12usize {
        aus.push(annexb_au(&[
            &set[(i + 1) % 3],
            &[0x65, 0x88, 0x84, 0x10 + i as u8],
        ]));
    }
    let bytes = avc_ts_over(&aus);
    let (baseline, base_log) = events_chunked(&bytes, bytes.len());
    // First sight of PPS 1 and PPS 2 is two updates (their bytes are new);
    // the 12 rotation steps after that add none (the old code gave ~13).
    assert!(
        baseline == 2,
        "rotation must not flap: got {baseline} updates"
    );
    let all_in_first_unit: Vec<Vec<u8>> = vec![annexb_au(&[
        &sps,
        &set[0],
        &set[1],
        &set[2],
        &[0x65, 0x88, 0x84, 0x01],
    ])]
    .into_iter()
    .chain(
        (0..12usize)
            .map(|i| annexb_au(&[&set[(i + 1) % 3], &[0x65, 0x88, 0x84, 0x10 + i as u8]])),
    )
    .collect();
    let bytes2 = avc_ts_over(&all_in_first_unit);
    for chunk in [1usize, 7, 187, 188, 189, 1000] {
        let (u, log) = events_chunked(&bytes2, chunk);
        assert_eq!(u, 0, "chunk {chunk}: all ids announced up front, so none");
        let (_, ref_log) = events_chunked(&bytes2, bytes2.len());
        assert_eq!(log, ref_log, "chunk {chunk}: event sequence differs");
        let (ub, lb) = events_chunked(&bytes, chunk);
        assert_eq!(ub, baseline, "chunk {chunk}: update count differs");
        assert_eq!(lb, base_log, "chunk {chunk}: event sequence differs");
    }
}

/// A genuinely new PPS (same length, different bytes) after a rotation has
/// settled is still exactly one `TrackUpdated`.
#[test]
fn same_length_pps_change_after_rotation_raises_exactly_one_update() {
    let (sps, pps, _) = real_avc_parameter_sets();
    let set = rotating_pps_set(&pps);
    // A genuinely new PPS: a fourth id, announced after the rotation settled.
    let changed = pps_with_id(&pps, 3);
    assert!(!set.contains(&changed));
    let mut aus = vec![annexb_au(&[
        &sps,
        &set[0],
        &set[1],
        &set[2],
        &[0x65, 0x88, 0x84, 0x01],
    ])];
    for i in 0..6usize {
        aus.push(annexb_au(&[
            &set[i % 3],
            &[0x65, 0x88, 0x84, 0x10 + i as u8],
        ]));
    }
    aus.push(annexb_au(&[&changed, &[0x65, 0x88, 0x84, 0x40]]));
    for i in 0..6usize {
        aus.push(annexb_au(&[
            &set[i % 3],
            &[0x65, 0x88, 0x84, 0x50 + i as u8],
        ]));
        aus.push(annexb_au(&[&changed, &[0x65, 0x88, 0x84, 0x60 + i as u8]]));
    }
    let bytes = avc_ts_over(&aus);
    let (updates, base) = events_chunked(&bytes, bytes.len());
    assert_eq!(updates, 1, "exactly one update for the one real change");
    for chunk in [1usize, 188, 1000] {
        assert_eq!(events_chunked(&bytes, chunk).1, base, "chunk {chunk}");
    }
}

/// Issue #1186 (follow-up of #1166): one PPS id whose content switches
/// A -> B -> A (an encoder changing settings and back) is re-reported at
/// EVERY switch. The old "never seen before" test reported A -> B but
/// missed B -> A because A had been seen.
#[test]
fn pps_a_b_a_on_one_id_is_reported_at_every_switch() {
    let (sps, pps, _) = real_avc_parameter_sets();
    let a = pps.clone();
    // Same id (0), different content: flip a bit inside the body.
    let mut b = pps.clone();
    let mid = b.len() - 2;
    b[mid] ^= 0x04;
    assert!(parameter_set_is_valid(NalCodec::Avc, &b));
    assert_eq!(pps_id(Codec::H264, &a), pps_id(Codec::H264, &b));
    assert_ne!(a, b);
    let idr = [0x65u8, 0x88, 0x84, 0x01];
    // A, then B (x3 repeats), then A again (x3), then B, then A.
    let mut aus = vec![annexb_au(&[&sps, &a, &idr])];
    let mut seq: Vec<&Vec<u8>> = Vec::new();
    for _ in 0..3 {
        seq.push(&b);
    }
    for _ in 0..3 {
        seq.push(&a);
    }
    seq.push(&b);
    seq.push(&a);
    for (i, p) in seq.iter().enumerate() {
        aus.push(annexb_au(&[p, &[0x65, 0x88, 0x84, 0x10 + i as u8]]));
    }
    let bytes = avc_ts_over(&aus);
    let (updates, base) = events_chunked(&bytes, bytes.len());
    // A->B, B->A, A->B, B->A: four real switches (repeats are silent).
    assert_eq!(updates, 4, "every A<->B switch on one id is a change");
    for chunk in [1usize, 188, 1000] {
        assert_eq!(events_chunked(&bytes, chunk).1, base, "chunk {chunk}");
    }
}

/// The same switching on a *different id* per set is rotation, not change:
/// ids 0 and 1 coexist, so A, B, A, B is silent after B's first sight.
#[test]
fn pps_alternating_between_two_ids_is_rotation_not_change() {
    let (sps, pps, _) = real_avc_parameter_sets();
    let a = pps_with_id(&pps, 0);
    let b = pps_with_id(&pps, 1);
    let idr = [0x65u8, 0x88, 0x84, 0x01];
    let mut aus = vec![annexb_au(&[&sps, &a, &idr])];
    for i in 0..8usize {
        let p = if i % 2 == 0 { &b } else { &a };
        aus.push(annexb_au(&[p, &[0x65, 0x88, 0x84, 0x10 + i as u8]]));
    }
    let bytes = avc_ts_over(&aus);
    let (updates, _) = events_chunked(&bytes, bytes.len());
    assert_eq!(updates, 1, "only the first sight of id 1");
}

/// Issue #1171: parameter sets that are over the `avcC` u16 length limit,
/// or whose body does not parse, are ignored — no `TrackUpdated` is
/// raised, the track's config stays serializable, each rejection is an
/// `InputDegraded::InvalidParameterSet`, and the event sequence is
/// identical at every chunk size.
#[test]
fn invalid_parameter_sets_are_ignored_and_counted() {
    let (sps, pps, _) = real_avc_parameter_sets();
    // The 85 704-byte "SPS" of the report: real header, garbage body.
    let mut huge_sps = sps.clone();
    huge_sps.resize(85_704, 0xA5);
    // Right type, truncated: cannot parse to a geometry.
    let stub_sps = vec![0x67u8, 0x42, 0x00, 0x1E, 0xAB, 0x40];
    let idr = [0x65u8, 0x88, 0x84, 0x01];
    let aus = vec![
        annexb_au(&[&sps, &pps, &idr]),
        annexb_au(&[&huge_sps, &pps, &idr]),
        annexb_au(&[&stub_sps, &idr]),
        annexb_au(&[&sps, &pps, &idr]),
    ];
    let bytes = avc_ts_over(&aus);
    let (updates, base) = events_chunked(&bytes, bytes.len());
    assert_eq!(updates, 0, "invalid sets must not raise TrackUpdated");
    let added = base.iter().filter(|l| l.starts_with("TrackAdded")).count();
    assert_eq!(added, 1, "one track, from the valid set only");
    let rejected = base
        .iter()
        .filter(|l| l.contains("InvalidParameterSet"))
        .count();
    assert_eq!(rejected, 2, "the huge and the stub SPS: {base:?}");
    // Every config the demuxer emitted serializes.
    let media = crate::collect::media_from_ts(&bytes).expect("demux");
    for t in &media.tracks {
        let CodecConfig::Avc { config, .. } = t.config() else {
            continue;
        };
        assert!(config.try_to_bytes().is_ok());
    }
    for chunk in [1usize, 7, 187, 188, 189, 1000] {
        assert_eq!(events_chunked(&bytes, chunk).1, base, "chunk {chunk}");
    }
}

/// The same PPS remembering applies to HEVC; VPS/SPS still compare to the current set.
#[test]
fn hevc_rotating_parameter_sets_are_not_changes() {
    let hdr = |t: u8| [t << 1, 0x01];
    let nal = |t: u8, tag: u8| {
        let mut n = hdr(t).to_vec();
        n.push(tag);
        n
    };
    // The SPS must be a real, parseable one (invalid sets are ignored,
    // #1171): a verbatim 320x240 Main SPS from a committed capture.
    let real_sps: Vec<u8> = test_fixtures::vectors::HEVC_MAIN_SPS_320X240.to_vec();
    let mut real_sps_b = real_sps.clone();
    *real_sps_b.last_mut().unwrap() ^= 0x01;
    let (v, s) = (nal(H265_NAL_VPS, 1), real_sps);
    // PPS bodies whose first byte is `ue(pps_pic_parameter_set_id)` followed
    // by the stop bit (H.265 §7.3.2.3.1): id 1 = `010`, id 2 = `011`, id 3 =
    // `00100`, each then `1` and zero padding. Distinct ids = rotation.
    let ppss = [
        nal(H265_NAL_PPS, 0b0101_0000),
        nal(H265_NAL_PPS, 0b0111_0000),
    ];
    let mut sets = ParameterSets::default();
    let au = |p: &Vec<u8>| annexb_au(&[&v, &s, p]);
    assert!(sets.observe(Codec::Hevc, &au(&ppss[0])));
    assert!(
        sets.observe(Codec::Hevc, &au(&ppss[1])),
        "first sight of PPS 2"
    );
    for i in 0..8 {
        assert!(
            !sets.observe(Codec::Hevc, &au(&ppss[i % 2])),
            "rotation step {i} is a repeat"
        );
    }
    assert!(sets.observe(Codec::Hevc, &au(&nal(H265_NAL_PPS, 0b0010_0100))));
    // Issue #1186: id 1 re-announced with different bytes, then back to the
    // original — a change at BOTH switches (the second is an already-seen
    // set, which a "never seen before" test would have missed).
    let id1_other = nal(H265_NAL_PPS, 0b0101_1000);
    assert!(sets.observe(Codec::Hevc, &au(&id1_other)), "id 1 content B");
    assert!(sets.observe(Codec::Hevc, &au(&ppss[0])), "id 1 back to A");
    let sps2 = real_sps_b;
    assert!(sets.observe(Codec::Hevc, &annexb_au(&[&sps2])), "SPS B");
    assert!(
        sets.observe(Codec::Hevc, &annexb_au(&[&s])),
        "SPS back to A"
    );
}

/// The (SPS, PPS, width) of the fixture's first and second resolution.
fn two_resolution_sets() -> [(Vec<u8>, Vec<u8>, u16); 2] {
    let path = test_fixtures::path("ts/h264-two-resolutions.ts");
    let bytes = std::fs::read(&path).unwrap();
    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&bytes).expect("valid timing");
    demux.finish().expect("valid timing");
    let mut out = Vec::new();
    while let Some(e) = demux.poll_event() {
        let spec = match e {
            DemuxEvent::TrackAdded(s) | DemuxEvent::TrackUpdated(s) => s,
            _ => continue,
        };
        if let CodecConfig::Avc { config, width, .. } = spec.config {
            let r = &config.config;
            out.push((r.sps[0].get().to_vec(), r.pps[0].get().to_vec(), width));
        }
    }
    assert!(out.len() >= 2 && out[0].2 != out[1].2, "two resolutions");
    [out[0].clone(), out[1].clone()]
}

/// SPS A -> B -> A (a resolution change and back) is a real config change
/// at EVERY switch, even though A was seen before; PPS rotation tolerance
/// must not leak into the SPS.
#[test]
fn sps_switch_a_b_a_raises_an_update_per_switch() {
    let [a, b] = two_resolution_sets();
    let au =
        |x: &(Vec<u8>, Vec<u8>, u16), t: u8| annexb_au(&[&x.0, &x.1, &[0x65, 0x88, 0x84, t]]);
    let aus = vec![au(&a, 1), au(&b, 2), slice_only_au(3), au(&a, 4), au(&b, 5)];
    let bytes = avc_ts_over(&aus);
    let (n, base) = events_chunked(&bytes, bytes.len());
    assert_eq!(n, 3, "one update for each of the three switches");
    for chunk in [1usize, 7, 187, 188, 189, 1000] {
        assert_eq!(events_chunked(&bytes, chunk).1, base, "chunk {chunk}");
    }
}

