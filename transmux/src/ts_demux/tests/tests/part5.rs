/// Issue #2719: every clock observation must reach the consumer and the
/// batch IR with its own wire PCR parts, an off-clock extension included.
///
/// A PCR is a 33-bit base plus a 9-bit extension (§2.4.3.5); an extension
/// in `300..=511` is off the 27 MHz clock, so an event's `ticks` view
/// cannot name it. The batch fold used to match one queued wire PCR
/// against each event's `ticks` and fall back to `Pcr::from_27mhz`, so
/// every observation after the first lost that extension and a failed
/// rebuild dropped the sample silently.
#[test]
fn every_clock_reference_keeps_its_own_wire_pcr_parts() {
    use mpeg_ts::ts::Pcr;

    /// `PCR_base` of the on-clock observation (90 kHz units).
    const BASE: u64 = 1_000_000;
    /// One `PCR_base` step; on the 27 MHz clock this is 300 ticks, which
    /// carries an extension of exactly [`OFF_CLOCK_EXT`].
    const BASE_STEP: u64 = 1;
    /// A `PCR_ext` past the 27 MHz clock's own modulus (300), inside the
    /// 9-bit field: only a lossless parse keeps it.
    const OFF_CLOCK_EXT: u16 = 511;
    /// An on-clock extension, for the first observation.
    const ON_CLOCK_EXT: u16 = 0;
    /// Encoded PCR/OPCR field width (§2.4.3.5).
    const PCR_FIELD_LEN: usize = 6;
    /// `adaptation_field_length` sits right after the 4-byte TS header.
    const AF_LENGTH_AT: usize = 4;
    /// The 9-bit extension's top bit within the first extension byte (bit
    /// 0; bits 6-1 are the reserved bits, bit 7 the base's last bit).
    const OFF_CLOCK_EXT_HIGH_BIT: u8 = 0x01;
    /// `stream_id` of the PES the access units travel in (Table 2-22).
    const PES_STREAM_ID: u8 = 0xE0;
    /// A length-prefixed H.264 SPS NAL unit
    /// (`sequence_parameter_set_rbsp()`, ISO/IEC 14496-10 §7.3.2.1.1):
    /// what recovers the program's codec config.
    const SPS_NAL: [u8; 2] = [0x67, 0x42];
    /// One access unit, ample for probe-head resolution.
    const AU_COUNT: usize = 8;
    /// Continuity counter of the access-unit packets.
    const AU_CC: u8 = 0;
    /// The stream's `PCR_base` per observation, in arrival order.
    const BASES: [u64; 2] = [BASE, BASE + BASE_STEP];
    /// The stream's `PCR_ext` per observation, in arrival order.
    const EXTS: [u16; 2] = [ON_CLOCK_EXT, OFF_CLOCK_EXT];

    /// One PCR-only packet (§2.4.3.4: adaptation field present, no
    /// payload), and the continuity counter it carries.
    fn pcr_packet(pcr: Pcr, cc: u8) -> [u8; TS_PACKET_SIZE] {
        let mut adaptation = mpeg_ts::ts::AdaptationField::new();
        adaptation.pcr = Some(pcr);
        let body_len = adaptation.serialized_len();
        let mut packet = null_packet();
        let header = mpeg_ts::ts::TsHeader {
            tei: false,
            pusi: false,
            pid: ES_PID_UNDER_TEST,
            scrambling: mpeg_ts::ts::ScramblingControl::NotScrambled,
            adaptation_field_control: mpeg_ts::ts::AdaptationFieldControl::AdaptationOnly,
            continuity_counter: mpeg_ts::ts::ContinuityCounter::from_wire_masked(cc),
        };
        header
            .serialize_into(&mut packet[..4])
            .expect("a 4-byte TS header fits");
        packet[AF_LENGTH_AT] =
            u8::try_from(body_len).expect("an adaptation field is one length byte");
        adaptation
            .serialize_into(&mut packet[AF_LENGTH_AT + 1..AF_LENGTH_AT + 1 + body_len])
            .expect("the adaptation field fits the rest of the packet");
        assert_eq!(packet.len(), TS_PACKET_SIZE);
        packet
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
        &pmt_body_with_pcr_pid(ES_PID_UNDER_TEST, STREAM_TYPE_AVC, ES_PID_UNDER_TEST),
    ));
    // An on-clock packet is built through the crate's own serializer; the
    // off-clock one needs a 27 MHz value that has no `Pcr`, so its field
    // bytes are patched afterwards.
    let on_clock = Pcr::from_parts(BASES[0], EXTS[0]).expect("ext 0 is on the clock");
    let second = Pcr::from_parts(BASES[1], EXTS[0]).expect("ext 0 is on the clock");
    let mut off_clock = pcr_packet(second, 0);
    let mut field = second.to_field_bytes();
    field[PCR_FIELD_LEN - 2] =
        (field[PCR_FIELD_LEN - 2] & !OFF_CLOCK_EXT_HIGH_BIT) | ((EXTS[1] >> 8) as u8);
    field[PCR_FIELD_LEN - 1] = EXTS[1] as u8;
    off_clock[AF_LENGTH_AT + 2..AF_LENGTH_AT + 2 + PCR_FIELD_LEN].copy_from_slice(&field);
    input.extend_from_slice(&pcr_packet(on_clock, 0));
    input.extend_from_slice(&off_clock);
    // Abandonment re-runs resolution, which drops the queued clock events,
    // so the PID must resolve: access units carrying a codec config do.
    let mut au = Vec::new();
    au.extend_from_slice(&SPS_NAL);
    let pes = pes_packet(PES_STREAM_ID, BASE as i64, None, &au);
    let packets = pes_packets(ES_PID_UNDER_TEST, AU_CC, &pes);
    for _ in 0..AU_COUNT {
        input.extend_from_slice(&packets);
    }

    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&input).expect("valid timing");
    let observed: Vec<Pcr> = std::iter::from_fn(|| demux.poll_event())
        .filter_map(|event| match event {
            DemuxEvent::ClockReference { pcr: Some(pcr), .. } => Some(pcr),
            _ => None,
        })
        .collect();
    assert_eq!(
        observed
            .iter()
            .map(|pcr| (pcr.base(), pcr.extension()))
            .collect::<Vec<_>>(),
        BASES.into_iter().zip(EXTS).collect::<Vec<_>>(),
        "every observation reaches the consumer with its own wire parts"
    );

    let media = crate::collect::media_from_ts(&input).expect("a PMT-declared PCR PID demuxes");
    assert_eq!(
        media
            .pcr
            .iter()
            .map(|sample| (sample.pcr.base(), sample.pcr.extension()))
            .collect::<Vec<_>>(),
        alloc::vec![(BASE, ON_CLOCK_EXT), (BASE + BASE_STEP, OFF_CLOCK_EXT)],
        "the IR keeps every observation's own wire parts, not just the first"
    );
}

// === Audit 21 finding 57: MPEG-2 random-access detection, PSI CRC gate,
// === and the two DoS caps, pinned at their boundaries.

/// An E-AC-3 header whose `frmsiz` is 0 announces a two-byte "frame", below
/// [`Eac3Sync`]'s eight-byte minimum: the split stops rather than emitting
/// it as a sample (ETSI TS 102 366 §E.1.2.2 `frmsiz` is words minus one).
#[test]
fn split_stops_at_a_degenerate_frame_length() {
    let mut buf = alloc::vec![0x0B, 0x77, 0x00, 0x00, 0x00, 0x80];
    buf.extend_from_slice(&[0u8; 32]);
    assert!(
        matches!(Eac3Sync::parse(&buf), SyncParse::Frame(_, 2)),
        "the header parses and announces (frmsiz 0 + 1) * 2 bytes"
    );
    let split =
        split_frames_with_tail::<Eac3Sync>(&buf, &mut broadcast_bitstream::Findings::new());
    assert!(
        split.frames().is_empty(),
        "a frame shorter than the minimum is not emitted"
    );
    assert_eq!(
        split.tail_start(),
        buf.len(),
        "and it is not carried either"
    );
}

/// A frame of exactly [`Eac3Sync`]'s minimum length is a frame, not a
/// degenerate header: `frmsiz` 3 is (3 + 1) * 2 = 8 bytes.
#[test]
fn a_frame_of_exactly_the_minimum_length_is_split() {
    let mut buf = alloc::vec![0x0B, 0x77, 0x00, 0x03, 0x00, 0x80];
    buf.extend_from_slice(&[0u8; 18]);
    let split =
        split_frames_with_tail::<Eac3Sync>(&buf, &mut broadcast_bitstream::Findings::new());
    assert_eq!(split.frames().len(), 1, "one whole frame");
    assert_eq!(split.frames()[0].1.len(), Eac3Sync::MIN_FRAME_LEN);
    assert_eq!(split.frames()[0].0, 0);
    assert_eq!(split.tail_start(), buf.len(), "nothing carried");
}

/// `picture_coding_type` and the audio re-anchor threshold are literal
/// spec/latency numbers: the threshold is 20 ms of 90 kHz (1 800 ticks)
/// unless twice a sample period is wider.
#[test]
fn audio_reanchor_threshold_is_twenty_ms_or_two_sample_periods() {
    assert_eq!(AUDIO_REANCHOR_THRESHOLD_MS, 20);
    // 48 kHz: one sample period is ceil(90 000 / 48 000) = 2 ticks, so the
    // 20 ms bound stands.
    assert_eq!(audio_discontinuity_threshold_90k(timescale(48_000)), 1_800);
    // A 50 Hz frame rate has a 1 800-tick period: twice that is wider.
    assert_eq!(audio_discontinuity_threshold_90k(timescale(50)), 3_600);
}

/// ADTS frames of the committed `fixtures/audio/aac.adts` fixture (48 kHz,
/// the frame length taken from each frame's own header).
fn adts_frames() -> Vec<Vec<u8>> {
    let mut path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.push("../fixtures/audio/aac.adts");
    let es = std::fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    let mut frames = Vec::new();
    let mut at = 0usize;
    while at + 7 <= es.len() {
        assert_eq!((es[at], es[at + 1] & 0xF0), (0xFF, 0xF0), "ADTS syncword");
        let len = (usize::from(es[at + 3] & 0x03) << 11)
            | (usize::from(es[at + 4]) << 3)
            | (usize::from(es[at + 5]) >> 5);
        assert!(len >= 7 && at + len <= es.len());
        frames.push(es[at..at + len].to_vec());
        at += len;
    }
    frames
}

/// The audio re-anchor boundary: a wire stamp exactly one threshold away
/// from the predicted position is still the same timeline (the cursor
/// continues), one tick past it is a new one (the stamp wins).
#[test]
fn audio_reanchor_needs_more_than_a_threshold_step() {
    const SAMPLE_RATE: u32 = 48_000;
    /// One 1024-sample AAC frame on the 90 kHz PES clock.
    const FRAME_TICKS: i64 = 1_920;
    let frames = adts_frames();
    assert!(
        frames.len() >= 5,
        "the fixture carries at least five frames"
    );

    let mut input = psi_section_packets(PAT_PID_UNDER_TEST, 0, 0x00, &pat_body());
    input.extend_from_slice(&psi_section_packets(
        PMT_PID_UNDER_TEST,
        0,
        0x02,
        &pmt_body_with_pcr_pid(ES_PID_UNDER_TEST, STREAM_TYPE_AAC_ADTS, ES_PID_UNDER_TEST),
    ));
    let mut cc = 0u8;
    let push = |input: &mut Vec<u8>, cc: &mut u8, dts: i64, frame: &[u8]| {
        let pes = pes_packet(0xC0, dts, None, frame);
        let packets = pes_packets(ES_PID_UNDER_TEST, *cc, &pes);
        *cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
        input.extend_from_slice(&packets);
    };
    let base = 90_000i64;
    push(&mut input, &mut cc, base, &frames[0]);
    push(&mut input, &mut cc, base + FRAME_TICKS, &frames[1]);
    push(&mut input, &mut cc, base + 2 * FRAME_TICKS, &frames[2]);
    // Exactly one threshold (20 ms = 1 800 ticks) ahead of the predicted
    // position: still the same timeline, so the cursor continues and the
    // wire stamp is not adopted.
    let threshold = audio_discontinuity_threshold_90k(timescale(SAMPLE_RATE));
    assert_eq!(threshold, 1_800);
    let expected = base + 3 * FRAME_TICKS;
    push(&mut input, &mut cc, expected + 1_800, &frames[3]);
    // One tick further is a new time base: the wire stamp is adopted.
    push(
        &mut input,
        &mut cc,
        expected + FRAME_TICKS + 1_801,
        &frames[4],
    );

    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&input).expect("valid timing");
    demux.finish().expect("valid timing");
    let dts: Vec<i64> = std::iter::from_fn(|| demux.poll_event())
        .filter_map(|e| match e {
            DemuxEvent::Sample { sample, .. } => sample.timing.and_then(|t| t.dts()),
            _ => None,
        })
        .collect();
    // The track clock is the 48 kHz sample rate, so a 90 kHz frame period
    // of 1 920 ticks is 1 024 samples. The fourth stamp (one threshold
    // ahead of the predicted position) leaves the cursor where it was; the
    // fifth, one tick further, re-anchors on the wire stamp (52 032
    // samples) and continues one frame from there.
    assert_eq!(
        dts,
        alloc::vec![48_000, 49_024, 50_048, 51_072, 53_056],
        "within the threshold the cursor continues; past it the wire stamp wins"
    );
}

/// A restart drops an audio track's frame anchor: the first access unit of
/// the new timeline is stamped from the wire, not continued from the old
/// cursor.
#[test]
fn restart_timeline_drops_the_audio_anchor_seed() {
    const FRAME_TICKS: i64 = 1_920;
    let frames = adts_frames();
    let base = 90_000i64;

    // The same three access units, demuxed with and without a restart
    // between the second and the third. The third stamp is 1 000 ticks
    // (533 samples) past the cursor: within the re-anchor threshold, so
    // only a dropped seed makes the demuxer adopt it.
    let run = |restart: bool| -> Vec<i64> {
        let mut input = psi_section_packets(PAT_PID_UNDER_TEST, 0, 0x00, &pat_body());
        input.extend_from_slice(&psi_section_packets(
            PMT_PID_UNDER_TEST,
            0,
            0x02,
            &pmt_body_with_pcr_pid(ES_PID_UNDER_TEST, STREAM_TYPE_AAC_ADTS, ES_PID_UNDER_TEST),
        ));
        let mut cc = 0u8;
        let push = |input: &mut Vec<u8>, cc: &mut u8, dts: i64, frame: &[u8]| {
            let pes = pes_packet(ES_STREAM_ID_MPEG_AUDIO, dts, None, frame);
            let packets = pes_packets(ES_PID_UNDER_TEST, *cc, &pes);
            *cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
            input.extend_from_slice(&packets);
        };
        let mut demux = StreamingTsDemux::new(test_limits());
        let mut dts = Vec::new();
        let drain = |demux: &mut StreamingTsDemux, dts: &mut Vec<i64>| {
            while let Some(e) = demux.poll_event() {
                if let DemuxEvent::Sample { sample, .. } = e
                    && let Some(d) = sample.timing.and_then(|t| t.dts())
                {
                    dts.push(d);
                }
            }
        };
        push(&mut input, &mut cc, base, &frames[0]);
        push(&mut input, &mut cc, base + FRAME_TICKS, &frames[1]);
        demux.feed(&input).expect("valid timing");
        drain(&mut demux, &mut dts);
        if restart {
            demux.restart_timeline().expect("restart");
        }
        let mut after = Vec::new();
        let mut cc2 = 0u8;
        push(
            &mut after,
            &mut cc2,
            base + 2 * FRAME_TICKS + 1_000,
            &frames[2],
        );
        demux.feed(&after).expect("valid timing");
        demux.finish().expect("valid timing");
        drain(&mut demux, &mut dts);
        dts
    };

    assert_eq!(
        run(false),
        alloc::vec![48_000, 49_024, 50_048],
        "without a restart the cursor continues, one frame later"
    );
    assert_eq!(
        run(true),
        alloc::vec![48_000, 49_024, 50_581],
        "with a restart the new timeline's stamp comes from the wire"
    );
}

/// Every parameter-set kind counts: a truncated PPS and an undecodable
/// HEVC SPS must each register, not be skipped by their match arm.
#[test]
fn invalid_parameter_sets_are_counted_per_nal_type() {
    let (sps, pps, _width) = real_avc_parameter_sets();
    let annexb = |nals: &[&[u8]]| {
        let mut out = Vec::new();
        for nal in nals {
            out.extend_from_slice(&[0, 0, 0, 1]);
            out.extend_from_slice(nal);
        }
        out
    };
    assert_eq!(
        count_invalid_parameter_sets(Codec::H264, &annexb(&[&sps, &pps])),
        0,
        "the fixture's real SPS + PPS are valid"
    );
    // A PPS with the forbidden_zero_bit set (§7.3.1) is not a valid one.
    let broken_pps = [0xE8u8, 0xCE, 0x3C, 0x80];
    assert_eq!(
        count_invalid_parameter_sets(Codec::H264, &annexb(&[&sps, &broken_pps])),
        1,
        "an invalid PPS is counted"
    );
    // HEVC: SPS (33) with nuh_temporal_id_plus1 = 0 is invalid.
    let broken_hevc_sps = [0x42u8, 0x00, 0x01, 0x01];
    assert_eq!(
        count_invalid_parameter_sets(Codec::Hevc, &annexb(&[&broken_hevc_sps])),
        1,
        "an invalid HEVC SPS is counted"
    );
    assert_eq!(
        count_invalid_parameter_sets(Codec::Data(0x06), &annexb(&[&pps])),
        0,
        "an opaque codec has no parameter sets to judge"
    );
}

/// A re-anchoring payload that finishes a carried frame records the anchor
/// `lead` *before* the wire stamp, so the following access unit is still
/// predicted at the media cadence and continues the cursor.
#[test]
fn a_reanchor_past_a_carried_frame_keeps_the_prediction_on_cadence() {
    const FRAME_TICKS: i64 = 1_920;
    let frames = adts_frames();
    let mut input = psi_section_packets(PAT_PID_UNDER_TEST, 0, 0x00, &pat_body());
    input.extend_from_slice(&psi_section_packets(
        PMT_PID_UNDER_TEST,
        0,
        0x02,
        &pmt_body_with_pcr_pid(ES_PID_UNDER_TEST, STREAM_TYPE_AAC_ADTS, ES_PID_UNDER_TEST),
    ));
    let mut cc = 0u8;
    let push = |input: &mut Vec<u8>, cc: &mut u8, dts: i64, payload: &[u8]| {
        let pes = pes_packet(ES_STREAM_ID_MPEG_AUDIO, dts, None, payload);
        let packets = pes_packets(ES_PID_UNDER_TEST, *cc, &pes);
        *cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
        input.extend_from_slice(&packets);
    };
    let base = 90_000i64;
    // A whole frame, a partial one (carried), then the carried frame's rest
    // plus another whole frame — stamped a full second later, so it
    // re-anchors with `lead` = one carried frame.
    push(&mut input, &mut cc, base, &frames[0]);
    push(&mut input, &mut cc, base + FRAME_TICKS, &frames[1][..10]);
    let far = base + 1_000_000;
    let mut rest = frames[1][10..].to_vec();
    rest.extend_from_slice(&frames[2]);
    push(&mut input, &mut cc, far, &rest);
    // The next access unit sits 1 000 ticks past the on-cadence prediction
    // (within the 1 800-tick threshold), so it must continue the cursor
    // rather than re-anchor.
    push(&mut input, &mut cc, far + FRAME_TICKS + 1_000, &frames[3]);

    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&input).expect("valid timing");
    demux.finish().expect("valid timing");
    let dts: Vec<i64> = std::iter::from_fn(|| demux.poll_event())
        .filter_map(|e| match e {
            DemuxEvent::Sample { sample, .. } => sample.timing.and_then(|t| t.dts()),
            _ => None,
        })
        .collect();
    assert_eq!(dts.len(), 4, "one sample per frame: {dts:?}");
    assert_eq!(
        dts[3] - dts[2],
        1_024,
        "the last access unit continues the cursor by one frame ({dts:?})"
    );
}

/// The payload that merely finishes a frame held in the carry is mid-frame:
/// its bytes are not scanned for a new AudioSpecificConfig, even though a
/// header-looking sequence sits inside the frame body.
#[test]
fn a_carried_frames_body_is_not_reprobed_as_a_new_config() {
    // A 44.1 kHz ADTS header to plant inside a body (ISO/IEC 14496-3
    // §1.6.2.2: AOT 2, sf index 4, 2 channels = 0x12 0x10).
    let asc44 = AudioSpecificConfig::parse(&[0x12, 0x10]).expect("a 44.1 kHz ASC");
    const FRAME_LEN: usize = 207;
    /// Bytes of the frame carried across the boundary (its header included).
    const CARRY: usize = 50;
    /// Where inside the body the header-looking sequence sits.
    const PLANT_AT: usize = 60;
    let planted_header = asc44.to_adts_header(17).expect("44.1 kHz ADTS header");
    let mut carried = asc44
        .to_adts_header(u16::try_from(FRAME_LEN).unwrap())
        .expect("48 kHz-sized ADTS header for the carried frame")
        .to_vec();
    carried.resize(FRAME_LEN, 0x5A);
    carried[PLANT_AT..PLANT_AT + ADTS_HEADER_SIZE].copy_from_slice(&planted_header);
    // The planted header must sit in the payload, not in the carry.
    const { assert!(PLANT_AT > CARRY) };
    let parsed = match AdtsSync::parse(&carried[PLANT_AT..]) {
        SyncParse::Frame(h, 17) => AudioSpecificConfig::from_adts_header(&h),
        _ => panic!("the planted header must parse as a 17-byte frame"),
    };
    assert_eq!(
        parsed.effective_sampling_frequency(),
        Some(44_100),
        "a probe that reached it would report a config change"
    );

    let frames = adts_frames();
    let mut input = psi_section_packets(PAT_PID_UNDER_TEST, 0, 0x00, &pat_body());
    input.extend_from_slice(&psi_section_packets(
        PMT_PID_UNDER_TEST,
        0,
        0x02,
        &pmt_body_with_pcr_pid(ES_PID_UNDER_TEST, STREAM_TYPE_AAC_ADTS, ES_PID_UNDER_TEST),
    ));
    let mut cc = 0u8;
    let push = |input: &mut Vec<u8>, cc: &mut u8, dts: i64, payload: &[u8]| {
        let pes = pes_packet(ES_STREAM_ID_MPEG_AUDIO, dts, None, payload);
        let packets = pes_packets(ES_PID_UNDER_TEST, *cc, &pes);
        *cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
        input.extend_from_slice(&packets);
    };
    // A whole 48 kHz frame resolves the track, then the carried frame
    // straddles: `CARRY` bytes in the first PES, the rest (with the planted
    // header) opening the second.
    let mut first = frames[0].clone();
    first.extend_from_slice(&carried[..CARRY]);
    push(&mut input, &mut cc, 90_000, &first);
    let mut rest = carried[CARRY..].to_vec();
    rest.extend_from_slice(&frames[1]);
    push(&mut input, &mut cc, 90_000 + 1_920, &rest);

    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&input).expect("valid timing");
    demux.finish().expect("valid timing");
    let mut rates: Vec<u32> = Vec::new();
    let mut samples = 0;
    while let Some(e) = demux.poll_event() {
        match e {
            DemuxEvent::Sample { .. } => samples += 1,
            DemuxEvent::TrackUpdated(spec) => {
                if let CodecConfig::Aac { sample_rate: r, .. } = spec.config {
                    rates.push(r);
                }
            }
            _ => {}
        }
    }
    assert!(samples >= 2, "both whole frames are emitted, got {samples}");
    assert!(
        rates.iter().all(|&r| r == 48_000),
        "the planted header is mid-frame, so it cannot re-label the track: {rates:?}"
    );
}

/// A mid-stream flush emits the carried access unit at the seed cursor and
/// advances all three seed fields by that access unit's span, so the next
/// access unit continues instead of repeating it.
#[test]
fn flush_audio_carry_emits_at_the_cursor_and_advances_the_seed() {
    let mut au = eac3_frame(0);
    au.extend_from_slice(&eac3_dependent_frame(0));
    let mut anchor = AudioAnchor {
        seed: Some(AudioAnchorSeed {
            next_dts: 1_000,
            next_pts: 2_000,
            anchor_dts_uw: 90_000,
            anchor_pts_uw: 90_000,
            ticks_since_anchor: 0,
        }),
        duration_scale: 0,
        carry: au.clone(),
        hold_final_au: true,
        carry_provenance: None,
    };
    let mut events = VecDeque::new();
    flush_audio_carry(&AudioKind::Eac3, &mut anchor, TrackId::new(1), &mut events)
        .expect("the held access unit flushes");
    assert_eq!(events.len(), 1, "one whole access unit is emitted");
    let sample = match events.pop_front() {
        Some(DemuxEvent::Sample { sample, .. }) => sample,
        other => panic!("expected a Sample, got {other:?}"),
    };
    let timing = sample.timing.expect("stamped");
    assert_eq!((timing.dts(), timing.pts()), (Some(1_000), Some(2_000)));
    assert_eq!(timing.duration(), Some(1_536));
    let seed = anchor.seed.expect("the seed stays set");
    assert_eq!(
        (seed.next_dts, seed.next_pts, seed.ticks_since_anchor),
        (1_000 + 1_536, 2_000 + 1_536, 1_536),
        "every cursor advances by the flushed access unit's span"
    );
    assert_eq!(
        (seed.anchor_dts_uw, seed.anchor_pts_uw),
        (90_000, 90_000),
        "the drift-prediction anchor is left where it was established"
    );
    assert!(anchor.carry.is_empty(), "the carry is consumed");
}

/// Each flushed E-AC-3 access unit advances the seed cursor by its own
/// duration, so the next flush continues one frame later on both clocks.
#[test]
fn a_flushed_access_unit_advances_the_seed_cursor() {
    /// 1 536 samples per E-AC-3 syncframe at 48 kHz, and its 90 kHz span.
    const FRAME_SAMPLES: i64 = 1_536;
    const FRAME_TICKS: i64 = 2_880;
    let mut au = eac3_frame(0);
    au.extend_from_slice(&eac3_dependent_frame(0));
    let mut input = psi_section_packets(PAT_PID_UNDER_TEST, 0, 0x00, &pat_body());
    input.extend_from_slice(&psi_section_packets(
        PMT_PID_UNDER_TEST,
        0,
        0x02,
        &pmt_body_with_pcr_pid(ES_PID_UNDER_TEST, STREAM_TYPE_EAC3, ES_PID_UNDER_TEST),
    ));
    let mut cc = 0u8;
    let push = |input: &mut Vec<u8>, cc: &mut u8, dts: i64, au: &[u8]| {
        let pes = pes_packet(ES_STREAM_ID_MPEG_AUDIO, dts, None, au);
        let packets = pes_packets(ES_PID_UNDER_TEST, *cc, &pes);
        *cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
        input.extend_from_slice(&packets);
    };
    let base = 90_000i64;
    // A whole access unit first, so the track resolves and the dependent
    // substream turns the hold-back on; then three held ones, each split
    // from the next by a continuity gap (which flushes the held one).
    push(&mut input, &mut cc, base, &au);
    push(&mut input, &mut cc, base + FRAME_TICKS, &au);
    for k in 2..=3i64 {
        // Skip a continuity counter: the gap flushes what was held.
        cc = cc.wrapping_add(2);
        push(&mut input, &mut cc, base + k * FRAME_TICKS, &au);
    }

    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&input).expect("valid timing");
    demux.finish().expect("valid timing");
    let mut dts = Vec::new();
    let mut pts = Vec::new();
    while let Some(e) = demux.poll_event() {
        if let DemuxEvent::Sample { sample, .. } = e
            && let Some(t) = sample.timing
        {
            dts.push(t.dts());
            pts.push(t.pts());
        }
    }
    let start = 48_000i64;
    let want: Vec<Option<i64>> = (0..dts.len() as i64)
        .map(|k| Some(start + k * FRAME_SAMPLES))
        .collect();
    assert_eq!(dts, want, "every flush continues one frame later");
    assert_eq!(pts, want, "and so does the presentation cursor");
}

/// A held-back E-AC-3 access unit flushed by a continuity gap advances the
/// frame cursor by its own duration, so the next access unit continues one
/// frame later instead of repeating it.
#[test]
fn a_flushed_held_access_unit_advances_the_cursor() {
    const FRAME_TICKS: i64 = 2_880;
    let mut au = eac3_frame(0);
    au.extend_from_slice(&eac3_dependent_frame(0));
    let mut input = psi_section_packets(PAT_PID_UNDER_TEST, 0, 0x00, &pat_body());
    input.extend_from_slice(&psi_section_packets(
        PMT_PID_UNDER_TEST,
        0,
        0x02,
        &pmt_body_with_pcr_pid(ES_PID_UNDER_TEST, STREAM_TYPE_EAC3, ES_PID_UNDER_TEST),
    ));
    let mut cc = 0u8;
    let push = |input: &mut Vec<u8>, cc: u8, dts: i64, au: &[u8]| {
        let pes = pes_packet(ES_STREAM_ID_MPEG_AUDIO, dts, None, au);
        input.extend_from_slice(&pes_packets(ES_PID_UNDER_TEST, cc, &pes));
    };
    let base = 90_000i64;
    push(&mut input, cc, base, &au);
    let packets = {
        let pes = pes_packet(ES_STREAM_ID_MPEG_AUDIO, base + FRAME_TICKS, None, &au);
        pes_packets(ES_PID_UNDER_TEST, cc, &pes)
    };
    cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
    input.extend_from_slice(&packets);
    // A continuity gap: the held access unit is flushed at the cursor and
    // the carry is dropped.
    push(&mut input, cc.wrapping_add(2), base + 2 * FRAME_TICKS, &au);
    // A further access unit on the same timeline continues from the cursor.
    push(&mut input, cc.wrapping_add(3), base + 3 * FRAME_TICKS, &au);

    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&input).expect("valid timing");
    demux.finish().expect("valid timing");
    let dts: Vec<i64> = std::iter::from_fn(|| demux.poll_event())
        .filter_map(|e| match e {
            DemuxEvent::Sample { sample, .. } => sample.timing.and_then(|t| t.dts()),
            _ => None,
        })
        .collect();
    assert_eq!(
        dts,
        alloc::vec![48_000, 49_536, 51_072, 52_608],
        "each one-frame access unit advances the 48 kHz cursor by 1 536"
    );
}

/// An E-AC-3 access unit held back for a possible dependent substream is
/// flushed at the old cursor when the next PES re-anchors, and the cursor
/// then moves past it by exactly what was flushed.
#[test]
fn a_held_access_unit_is_flushed_at_the_old_cursor_on_a_reanchor() {
    /// 1 536 samples per E-AC-3 syncframe at 48 kHz.
    const FRAME_TICKS: i64 = 2_880;
    let mut au = eac3_frame(0);
    au.extend_from_slice(&eac3_dependent_frame(0));
    let mut input = psi_section_packets(PAT_PID_UNDER_TEST, 0, 0x00, &pat_body());
    input.extend_from_slice(&psi_section_packets(
        PMT_PID_UNDER_TEST,
        0,
        0x02,
        &pmt_body_with_pcr_pid(ES_PID_UNDER_TEST, STREAM_TYPE_EAC3, ES_PID_UNDER_TEST),
    ));
    let mut cc = 0u8;
    let push = |input: &mut Vec<u8>, cc: &mut u8, dts: i64, au: &[u8]| {
        let pes = pes_packet(ES_STREAM_ID_MPEG_AUDIO, dts, None, au);
        let packets = pes_packets(ES_PID_UNDER_TEST, *cc, &pes);
        *cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
        input.extend_from_slice(&packets);
    };
    let base = 90_000i64;
    push(&mut input, &mut cc, base, &au);
    push(&mut input, &mut cc, base + FRAME_TICKS, &au);
    // One second later: a new time base, so the held AU is flushed first.
    push(&mut input, &mut cc, base + 2 * FRAME_TICKS + 90_000, &au);

    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&input).expect("valid timing");
    demux.finish().expect("valid timing");
    let dts: Vec<i64> = std::iter::from_fn(|| demux.poll_event())
        .filter_map(|e| match e {
            DemuxEvent::Sample { sample, .. } => sample.timing.and_then(|t| t.dts()),
            _ => None,
        })
        .collect();
    assert_eq!(
        dts,
        alloc::vec![48_000, 49_536, 99_072],
        "the held AU continues the old cursor; the re-anchored one follows it"
    );
}

/// `advance_one_behind` takes a sample's span from the DTS delta to the
/// next access unit, never from their sum.
#[test]
fn one_behind_duration_is_the_delta_not_the_sum() {
    let mut events = VecDeque::new();
    let mut pending = None;
    let mut last_duration = 0u32;
    // Three access units 3 000 ticks apart, starting at 9 000 (a non-zero
    // base: `dts + prev` would read 21 000 rather than 3 000).
    for dts in [9_000i128, 12_000, 15_000] {
        advance_one_behind(
            &mut pending,
            &mut last_duration,
            OneBehindAu {
                data: alloc::vec![0u8; 4].into(),
                is_sync: false,
                damaged: false,
                pts_uw: dts,
                dts_uw: dts,
                dts_source: DtsSource::Wire,
                display: None,
                pending_events: PendingDisplayEvents::default(),
            },
            false,
            TrackId::new(1),
            EventProvenance::default(),
            &mut events,
        );
    }
    let durations: Vec<Option<u32>> = events
        .iter()
        .filter_map(|e| match e {
            DemuxEvent::Sample { sample, .. } => Some(sample.timing.and_then(|t| t.duration())),
            _ => None,
        })
        .collect();
    assert_eq!(durations, alloc::vec![Some(3_000), Some(3_000)]);

    // A data track takes its span from the PTS delta instead.
    let mut events = VecDeque::new();
    let mut pending = None;
    let mut last_duration = 0u32;
    for pts in [9_000i128, 12_000, 15_000] {
        advance_one_behind(
            &mut pending,
            &mut last_duration,
            OneBehindAu {
                data: alloc::vec![0u8; 4].into(),
                is_sync: false,
                damaged: false,
                pts_uw: pts,
                dts_uw: pts,
                dts_source: DtsSource::Wire,
                display: None,
                pending_events: PendingDisplayEvents::default(),
            },
            true,
            TrackId::new(2),
            EventProvenance::default(),
            &mut events,
        );
    }
    let durations: Vec<Option<u32>> = events
        .iter()
        .filter_map(|e| match e {
            DemuxEvent::Sample { sample, .. } => Some(sample.timing.and_then(|t| t.duration())),
            _ => None,
        })
        .collect();
    assert_eq!(durations, alloc::vec![Some(3_000), Some(3_000)]);

    // A restart forgets the old timeline: a `Probing` PID drops the
    // backlog it accumulated and a `Live` audio track drops its anchor
    // seed, so the first access unit of the new timeline is stamped from
    // the wire exactly as a fresh demuxer would.
    let mut demux = StreamingTsDemux::new(test_limits());
    let mut input = psi_section_packets(PAT_PID_UNDER_TEST, 0, 0x00, &pat_body());
    input.extend_from_slice(&psi_section_packets(
        PMT_PID_UNDER_TEST,
        0,
        0x02,
        &pmt_body_with_pcr_pid(ES_PID_UNDER_TEST, STREAM_TYPE_AVC, ES_PID_UNDER_TEST),
    ));
    // Two access units that carry no SPS/PPS: the PID stays `Probing` and
    // buffers both in its backlog.
    let mut cc = 0u8;
    for i in 0..2i64 {
        let au = alloc::vec![0x00, 0x00, 0x00, 0x01, 0x41, 0x9A, i as u8];
        let pes = pes_packet(
            ES_STREAM_ID_VIDEO,
            9_000 + i * 3_600,
            Some(9_000 + i * 3_600),
            &au,
        );
        let packets = pes_packets(ES_PID_UNDER_TEST, cc, &pes);
        cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
        input.extend_from_slice(&packets);
    }
    demux.feed(&input).expect("valid timing");
    demux.restart_timeline().expect("restart");
    // The resolving access unit carries an SPS (a real one from the
    // fixture) plus a slice; only it and the following slice may surface.
    let (sps, slice, _width) = real_avc_parameter_sets();
    let mut after = Vec::new();
    let mut cc2 = 0u8;
    for (i, nal) in [sps, slice.clone(), slice].into_iter().enumerate() {
        let mut au = alloc::vec![0x00, 0x00, 0x00, 0x01];
        au.extend_from_slice(&nal);
        let dts = 90_000 + i as i64 * 3_600;
        let pes = pes_packet(ES_STREAM_ID_VIDEO, dts, Some(dts), &au);
        let packets = pes_packets(ES_PID_UNDER_TEST, cc2, &pes);
        cc2 = cc2.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
        after.extend_from_slice(&packets);
    }
    demux.feed(&after).expect("valid timing");
    demux.finish().expect("valid timing");
    let samples = std::iter::from_fn(|| demux.poll_event())
        .filter(|e| matches!(e, DemuxEvent::Sample { .. }))
        .count();
    assert_eq!(
        samples, 3,
        "the pre-restart backlog must not be replayed after the restart"
    );
}

/// A first PTS/DTS pair straddling 2^33 keeps its composition offset, and
/// so does a later pair whose PTS wraps one access unit before its DTS.
#[test]
fn a_stamp_pair_straddling_the_wrap_stays_on_one_timeline() {
    const WRAP: u64 = broadcast_common::clock33::WRAP_33BIT;
    let wrap = i128::from(WRAP);
    let mut epoch = ProgramEpoch::default();
    let mut state = WrapState::default();
    assert_eq!(
        state.push(3_600, WRAP - 3_600, &mut epoch),
        (wrap + 3_600, wrap - 3_600)
    );
    assert_eq!(
        state.push(7_200, WRAP - 1, &mut epoch),
        (wrap + 7_200, wrap - 1)
    );
    assert_eq!(
        state.push(10_800, 3_599, &mut epoch),
        (wrap + 10_800, wrap + 3_599)
    );
}

/// A signalled discontinuity lifts the offset so the new time base
/// continues past the last stamp emitted, and a program-wide shared offset
/// is adopted only when it lands **strictly** after that stamp.
#[test]
fn discontinuity_rebase_lifts_and_only_adopts_a_strictly_later_shared_offset() {
    let mut epoch = ProgramEpoch::default();
    let mut state = WrapState::default();
    // Seed at 90 000 ticks (one second of the 90 kHz clock).
    assert_eq!(state.push(0, 0, &mut epoch), (0, 0));
    assert_eq!(state.push(90_000, 90_000, &mut epoch), (90_000, 90_000));
    // The other streams of the programme are already stamped in the old
    // base when the splice is signalled.
    let mut other = WrapState::default();
    assert_eq!(other.push(0, 0, &mut epoch), (0, 0));
    assert_eq!(other.push(90_000, 90_000, &mut epoch), (90_000, 90_000));
    let mut third = WrapState::default();
    assert_eq!(third.push(0, 0, &mut epoch), (0, 0));
    assert_eq!(third.push(90_000, 90_000, &mut epoch), (90_000, 90_000));

    // A stamp exactly one nominal period (step) behind the last emitted one
    // is the new time base, not the old one's cadence: it is lifted to one
    // period past the last stamp (90 000 - 81 000 + 9 000 = 18 000).
    assert_eq!(
        state.rebase_at_discontinuity(81_000, 9_000, &mut epoch),
        DiscontinuityVerdict::Lifted
    );
    assert_eq!(state.discontinuity_offset, 18_000);

    // A move back by less than a period is the old base's own cadence.
    assert_eq!(
        state.rebase_at_discontinuity(99_000, 9_000, &mut epoch),
        DiscontinuityVerdict::Forward
    );

    // A second stream reaches the same new base. Its own lift would put the
    // first stamp at 99 000; a shared offset that lands exactly on the last
    // stamp emitted (90 000, a zero-length step) is refused in favour of
    // that own lift.
    epoch.splice_offset = Some(90_000);
    assert_eq!(
        other.rebase_at_discontinuity(0, 9_000, &mut epoch),
        DiscontinuityVerdict::Lifted
    );
    assert_eq!(
        other.discontinuity_offset, 99_000,
        "the own lift (90 000 - 0 + 9 000) is used, not the level shared offset"
    );

    // A shared offset landing exactly half the 33-bit range past the last
    // stamp is ambiguous (the unroll cannot tell it from a wrap), so it is
    // refused too: the own lift stands.
    epoch.splice_offset = Some(90_000 + broadcast_common::clock33::WRAP_33BIT_HALF as i128);
    assert_eq!(
        third.rebase_at_discontinuity(0, 9_000, &mut epoch),
        DiscontinuityVerdict::Lifted
    );
    assert_eq!(
        third.discontinuity_offset, 99_000,
        "half the range past the last stamp is not the same clock, so never shared"
    );
}

#[test]
fn eac3_tail_starts_a_new_unit_only_for_an_independent_substream() {
    // `bsid` (byte 5, ETSI TS 102 366 §4.4.1.1) up to 8 marks an AC-3
    // syncframe standing as independent substream 0: it begins an access
    // unit even though its `crc1` looks dependent.
    // `bsid` 1: an AC-3 syncframe. Its `crc1` (byte 2) looks dependent,
    // but the `bsid` check decides before the `strmtyp` one.
    assert!(Eac3Sync::tail_starts_new_unit(&[
        0x0B, 0x77, 0x40, 0x00, 0x00, 0x08
    ]));
    assert!(Eac3Sync::tail_starts_new_unit(&[
        0x0B, 0x77, 0x40, 0x00, 0x00, 0x40
    ]));
    // With `bsid` out of AC-3 range the `strmtyp` in the second syncword
    // byte decides: 0 independent (new unit), 1 dependent (continuation).
    assert!(Eac3Sync::tail_starts_new_unit(&[
        0x0B, 0x77, 0x00, 0x00, 0x00, 0x50
    ]));
    assert!(!Eac3Sync::tail_starts_new_unit(&[
        0x0B, 0x77, 0x40, 0x00, 0x00, 0x50
    ]));
    // Too short to judge: not counted as a new unit (the conservative
    // reading that keeps a dependent frame from moving the anchor).
    assert!(!Eac3Sync::tail_starts_new_unit(&[0x0B, 0x77]));
}

/// The pre-PMT replay cap stays 4 MiB exactly (issue #663 P5.2): a
/// `4 * 1024 * 1024` -> `4 + 1024 * 1024` slip would shrink it by 3 MiB
/// silently. The PES unit cap is the caller's, and unlimited by default
/// (#4146).
#[test]
fn dos_caps_are_pinned() {
    assert_eq!(MAX_UNATTRIBUTED_BYTES, 4_194_304);
    assert_eq!(
        StreamingTsDemux::new(test_limits()).max_pes_unit_bytes(),
        NonZeroUsize::MAX
    );
}

/// A long-form PSI section is trusted only when its CRC covers it exactly:
/// a length that runs past the slice, one shorter than the header plus CRC,
/// a short/`section_syntax_indicator = 0` section, and a single flipped CRC
/// byte are all refused, and the correctly covered section is accepted.
#[test]
fn psi_crc_gate_accepts_only_an_exactly_covered_section() {
    // A minimal long-form section: table_id 0x00, syntax 1, reserved 11,
    // section_length 9 (program_number, version/current_next, section
    // numbers, then the 4-byte CRC) = 12 bytes total.
    let mut section = alloc::vec![0x00, 0xB0, 0x09, 0x00, 0x01, 0xC1, 0x00, 0x00];
    let crc = broadcast_common::crc32_mpeg2::compute(&section);
    section.extend_from_slice(&crc.to_be_bytes());
    assert_eq!(section.len(), 12);
    assert!(
        mpeg_ts::section::crc_ok(&section),
        "a correct section is accepted"
    );

    let mut flipped = section.clone();
    flipped[8] ^= 0xFF;
    assert!(
        !mpeg_ts::section::crc_ok(&flipped),
        "one flipped CRC byte is refused"
    );

    assert!(
        !mpeg_ts::section::crc_ok(&section[..11]),
        "one byte short is refused"
    );
    assert!(
        !mpeg_ts::section::crc_ok(&section[..7]),
        "shorter than the header + CRC is refused"
    );

    let mut no_syntax = section.clone();
    no_syntax[1] &= 0x7F;
    assert!(
        !mpeg_ts::section::crc_ok(&no_syntax),
        "section_syntax_indicator 0 has no CRC to check"
    );

    let mut long_declared = section.clone();
    long_declared[2] = 0x0A; // one byte more than the slice carries
    assert!(
        !mpeg_ts::section::crc_ok(&long_declared),
        "a declared length past the slice is refused"
    );

    let mut short_declared = section.clone();
    short_declared[1] = 0xB0;
    short_declared[2] = 0x04; // header + CRC minimum is 8
    assert!(
        !mpeg_ts::section::crc_ok(&short_declared),
        "a section shorter than the header + CRC is refused"
    );

    // section_length is 12 bits: 259 is 0x103, so byte 1 carries
    // syntax(1) + reserved(0x30) + length_hi(0x01) = 0xB1. Taking the high
    // nibble whole (or ORing it) would read a different length.
    let mut long = alloc::vec![0x00, 0xB1, 0x03, 0x00, 0x01, 0xC1, 0x00, 0x00];
    long.extend(core::iter::repeat_n(0x00u8, 250));
    let crc = broadcast_common::crc32_mpeg2::compute(&long);
    long.extend_from_slice(&crc.to_be_bytes());
    assert_eq!(long.len(), 262, "8-byte header + 250 bytes + CRC");
    assert_eq!(
        (((long[1] & SECTION_LENGTH_HI_MASK) as usize) << 8) | long[2] as usize,
        259
    );
    assert!(
        mpeg_ts::section::crc_ok(&long),
        "a 259-byte section is accepted"
    );

    // A section declaring only 5 bytes after the header (8 total, below the
    // 8-byte header + 4-byte CRC minimum) is refused even when the trailer
    // that length would cover happens to match.
    let mut tiny = alloc::vec![0x00, 0xB0, 0x05, 0x00];
    let crc = broadcast_common::crc32_mpeg2::compute(&tiny);
    tiny.extend_from_slice(&crc.to_be_bytes());
    assert_eq!(tiny.len(), 8);
    assert!(
        !mpeg_ts::section::crc_ok(&tiny),
        "a section shorter than header + CRC is refused, not CRC-checked"
    );

    // section_syntax_indicator 0 means there is no CRC at all: a matching
    // trailer must not make such a section acceptable.
    let mut no_syntax_with_crc = alloc::vec![0x00, 0x00, 0x09, 0x00, 0x01, 0xC1, 0x00, 0x00];
    let crc = broadcast_common::crc32_mpeg2::compute(&no_syntax_with_crc);
    no_syntax_with_crc.extend_from_slice(&crc.to_be_bytes());
    assert_eq!(no_syntax_with_crc.len(), 12);
    assert!(
        !mpeg_ts::section::crc_ok(&no_syntax_with_crc),
        "no section_syntax_indicator, no CRC to accept"
    );
}

// ── audit 22: live-track attribution and the PES cap boundary ───────────

fn real_h264_ts() -> Vec<u8> {
    std::fs::read(test_fixtures::path("ts/h264-aac.ts")).expect("ts/h264-aac.ts")
}

fn video_pid_and_track(bytes: &[u8]) -> (u16, TrackId) {
    let media = crate::collect::media_from_ts(bytes).expect("demux");
    let track = media
        .tracks
        .iter()
        .find(|t| t.spec.config.is_video())
        .expect("video track");
    (
        track.spec.source_pid.expect("source pid").value(),
        track.spec.track_id,
    )
}

fn packets_of_pid(bytes: &[u8]) -> Vec<usize> {
    (0..bytes.len() / TS_PACKET_SIZE)
        .filter(|i| bytes[i * TS_PACKET_SIZE] == 0x47)
        .map(|i| i * TS_PACKET_SIZE)
        .collect()
}

fn pid_of(bytes: &[u8], off: usize) -> u16 {
    ((u16::from(bytes[off + 1]) & 0x1F) << 8) | u16::from(bytes[off + 2])
}

fn drain_events(demux: &mut StreamingTsDemux) -> Vec<DemuxEvent> {
    std::iter::from_fn(|| demux.poll_event()).collect()
}

#[test]
fn a_continuity_gap_on_a_live_pid_names_its_track() {
    let bytes = real_h264_ts();
    let (pid, track_id) = video_pid_and_track(&bytes);
    let mut mutated = bytes.clone();
    let offsets: Vec<usize> = packets_of_pid(&bytes)
        .into_iter()
        .filter(|&off| pid_of(&bytes, off) == pid)
        .collect();
    let off = offsets[60];
    mutated[off + 3] = (bytes[off + 3] & 0xF0) | (bytes[off + 3].wrapping_add(7) & 0x0F);

    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&mutated).expect("feed");
    let _ = demux.finish();
    let gap = drain_events(&mut demux)
        .into_iter()
        .find_map(|ev| match ev {
            DemuxEvent::InputDegraded {
                track,
                kind: InputDegradation::ContinuityGap { .. },
                provenance,
            } if provenance.pid.map(|p| p.value()) == Some(pid) => Some(track),
            _ => None,
        });
    assert_eq!(
        gap,
        Some(Some(track_id)),
        "a gap on a resolved PID names its live track, never None"
    );
}

#[test]
fn a_scrambled_payload_on_a_live_pid_names_its_track() {
    let bytes = real_h264_ts();
    let (pid, track_id) = video_pid_and_track(&bytes);
    let mut mutated = bytes.clone();
    let offsets: Vec<usize> = packets_of_pid(&bytes)
        .into_iter()
        .filter(|&off| pid_of(&bytes, off) == pid)
        .collect();
    let off = offsets[60];
    // transport_scrambling_control = 2 (even key), bits [7:6].
    mutated[off + 3] = (bytes[off + 3] & 0x3F) | 0x80;

    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&mutated).expect("feed");
    let _ = demux.finish();
    let scrambled = drain_events(&mut demux)
        .into_iter()
        .find_map(|ev| match ev {
            DemuxEvent::InputDegraded {
                track,
                kind: InputDegradation::Scrambled,
                provenance,
            } if provenance.pid.map(|p| p.value()) == Some(pid) => Some(track),
            _ => None,
        });
    assert_eq!(
        scrambled,
        Some(Some(track_id)),
        "scrambled payload on a resolved PID names its live track"
    );
}

#[test]
fn the_pes_cap_is_exclusive_and_names_the_live_track() {
    use crate::collect::{Collected as IrMedia, CollectedTrack as IrTrack};
    use crate::pipeline::{CodecConfig, Sample, TrackSpec};
    use crate::rtp_sdp::avc_config_from_sprop;

    let avc = avc_config_from_sprop("Z0IAKeKQFAe2AtwEBAaQeJEV,aM48gA==").unwrap();
    let spec = TrackSpec::new(
        TrackId::new(1),
        VIDEO_TIMESCALE,
        CodecConfig::Avc {
            config: avc,
            width: 0,
            height: 0,
        },
    );
    let samples = (0..3u32)
        .map(|i| {
            Sample::new(
                alloc::vec![0, 0, 0, 3, 0x65, 0xAA, i as u8],
                Some(i64::from(i) * 3_000),
                Some(i64::from(i) * 3_000),
                Some(3_000),
                i == 0,
            )
            .expect("valid timing")
        })
        .collect();
    let media = IrMedia::new(alloc::vec![IrTrack::new(spec, samples)], VIDEO_TIMESCALE);
    let ts_bytes = crate::ts_mux::mux_media_with(&media, Some(crate::DEFAULT_PSI_INTERVAL))
        .expect("mux to TS");

    let cap = TEST_PES_CAP_NZ;
    let mut demux = StreamingTsDemux::new(TsDemuxLimits {
        max_pes_unit_bytes: cap,
        ..test_limits()
    });
    demux.feed(&ts_bytes).expect("feed");
    demux.finish().expect("finish");
    while demux.poll_event().is_some() {}
    let pid = *demux
        .streams
        .keys()
        .find(|pid| matches!(demux.streams[pid].carrier, Carrier::Pes(_)))
        .expect("video ES");
    let stream = demux.streams.get_mut(&pid).expect("video ES");

    let mut events = VecDeque::new();
    let at_cap = alloc::vec![0u8; TEST_PES_CAP];
    feed_pes_bounded(stream, pid, true, &at_cap, cap, &mut events).expect("feed at cap");
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, DemuxEvent::Discontinuity { .. })),
        "exactly TEST_PES_CAP is accepted"
    );

    let over_cap = alloc::vec![0u8; TEST_PES_CAP + 1];
    feed_pes_bounded(stream, pid, true, &over_cap, cap, &mut events).expect("feed over cap");
    let track = events.iter().find_map(|e| match e {
        DemuxEvent::Discontinuity { track, .. } => Some(*track),
        _ => None,
    });
    assert_eq!(
        track,
        Some(Some(TrackId::new(1))),
        "one byte over the cap drops the PES and names the live track"
    );

    // The continuation path (`prev_len + payload`) has the same boundary.
    let mut events = VecDeque::new();
    let start = alloc::vec![0u8; 100];
    feed_pes_bounded(stream, pid, true, &start, cap, &mut events).expect("start");
    let rest = alloc::vec![0u8; TEST_PES_CAP - 100];
    feed_pes_bounded(stream, pid, false, &rest, cap, &mut events).expect("fill");
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, DemuxEvent::Discontinuity { .. })),
        "prev_len + payload == TEST_PES_CAP is accepted"
    );
    feed_pes_bounded(stream, pid, false, &[0u8], cap, &mut events).expect("one more");
    assert!(
        events
            .iter()
            .any(|e| matches!(e, DemuxEvent::Discontinuity { .. })),
        "prev_len + payload == MAX + 1 drops the PES"
    );

    // A unit that ended before its declared length on this now-live PID
    // names the track too.
    let mut events = VecDeque::new();
    let pes = alloc::vec![0u8, 0, 1, 0xE0, 0x00, 0x64, 0x80, 0x00, 0x00, 0xAA, 0xBB];
    let mut epoch = ProgramEpoch::default();
    on_completed_pes(
        stream,
        pid,
        None,
        &bytes::Bytes::from(pes),
        &mut epoch,
        &mut events,
    )
    .expect("truncated PES is reported, not fatal");
    let track = events.iter().find_map(|e| match e {
        DemuxEvent::InputDegraded {
            track,
            kind: InputDegradation::PesUnitTruncated { .. },
            ..
        } => Some(*track),
        _ => None,
    });
    assert_eq!(
        track,
        Some(Some(TrackId::new(1))),
        "a truncated unit on a live PID names its track"
    );
}

#[test]
fn an_adaptation_field_length_of_zero_is_not_a_discontinuity_signal() {
    let mut demux = StreamingTsDemux::new(test_limits());
    for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
        demux.feed(&null_packet()).expect("bootstrap");
    }
    let pkt = |cc: u8, payload_first: u8| {
        let mut p = [0xFFu8; TS_PACKET_SIZE];
        p[0] = 0x47;
        p[1] = 0x00;
        p[2] = 0x44;
        p[3] = 0x30 | (cc & 0x0F); // adaptation + payload
        p[4] = 0x00; // adaptation_field_length = 0
        p[5] = payload_first;
        p
    };
    demux.feed(&pkt(0, 0x00)).expect("first");
    // The payload's first byte has bit 7 set: with `>=` on the length this
    // packet would be mistaken for a signalled discontinuity.
    demux.feed(&pkt(5, 0x80)).expect("gap");
    let gap = drain_events(&mut demux)
        .into_iter()
        .find_map(|ev| match ev {
            DemuxEvent::InputDegraded {
                kind: InputDegradation::ContinuityGap { expected, got },
                ..
            } => Some((expected, got)),
            _ => None,
        });
    assert_eq!(
        gap,
        Some((1, 5)),
        "an empty adaptation field signals nothing"
    );
}

#[test]
fn the_degraded_budget_is_released_by_draining() {
    let mut demux = StreamingTsDemux::new(TsDemuxLimits {
        max_degraded_events: 2,
        ..test_limits()
    });
    for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
        demux.feed(&null_packet()).expect("bootstrap");
    }
    let gap_pair = |pid_hi: u8, pid_lo: u8| {
        let mut first = [0xFFu8; TS_PACKET_SIZE];
        first[0] = 0x47;
        first[1] = pid_hi & 0x1F;
        first[2] = pid_lo;
        first[3] = 0x10;
        first[4] = 0xAA;
        let mut second = first;
        second[3] = 0x15;
        second[4] = 0xBB;
        (first, second)
    };
    for wave in 0..3u8 {
        for k in 0..2u8 {
            let (a, b) = gap_pair(0x05, 0x10 + wave * 2 + k);
            demux.feed(&a).expect("first");
            demux.feed(&b).expect("gap");
        }
        let delivered = drain_events(&mut demux)
            .into_iter()
            .filter(|e| matches!(e, DemuxEvent::InputDegraded { .. }))
            .count();
        assert_eq!(delivered, 2, "wave {wave}: drained budget is reusable");
    }
    assert_eq!(
        demux.degraded_events_dropped(),
        0,
        "no phantom budget after draining"
    );
}

// ── audit 22 round 2: HEVC parameter-set gating and finalize_probe ─────

fn real_hevc_parameter_sets() -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    let bytes = std::fs::read(test_fixtures::path("ts/hevc/main.ts")).expect("hevc fixture");
    let media = crate::collect::media_from_ts(&bytes).expect("demux");
    let track = media
        .tracks
        .iter()
        .find(|t| matches!(t.config(), CodecConfig::Hevc { .. }))
        .expect("HEVC track");
    let (mut vps, mut sps, mut pps) = (None, None, None);
    for nal in
        broadcast_bitstream::iter_length_prefixed_nals(&track.samples[0].data).expect("lp")
    {
        match nal_unit_type(NalCodec::Hevc, nal) {
            Some(H265_NAL_VPS) => vps = Some(nal.to_vec()),
            Some(H265_NAL_SPS) => sps = Some(nal.to_vec()),
            Some(H265_NAL_PPS) => pps = Some(nal.to_vec()),
            _ => {}
        }
    }
    (vps.expect("VPS"), sps.expect("SPS"), pps.expect("PPS"))
}

fn flipped_nal(nal: &[u8]) -> Vec<u8> {
    let mut out = nal.to_vec();
    let at = out.len() - 2;
    out[at] ^= 0x01;
    out
}

fn invalid_hevc_nal(nal: &[u8]) -> Vec<u8> {
    let mut out = nal.to_vec();
    out[1] &= 0xF8;
    out
}

fn hevc_sps_from(fixture: &str) -> Vec<u8> {
    let bytes = std::fs::read(test_fixtures::path(fixture)).expect("hevc fixture");
    let media = crate::collect::media_from_ts(&bytes).expect("demux");
    let track = media
        .tracks
        .iter()
        .find(|t| matches!(t.config(), CodecConfig::Hevc { .. }))
        .expect("HEVC track");
    broadcast_bitstream::iter_length_prefixed_nals(&track.samples[0].data)
        .expect("lp")
        .into_iter()
        .find(|n| nal_unit_type(NalCodec::Hevc, n) == Some(H265_NAL_SPS))
        .expect("SPS")
        .to_vec()
}

#[test]
fn hevc_parameter_set_observe_rejects_garbage_and_reports_replacements() {
    let (vps, sps, pps) = real_hevc_parameter_sets();
    let mut sets = ParameterSets::default();
    assert!(sets.observe(Codec::Hevc, &annexb_au(&[&vps, &sps, &pps])));
    assert!(
        !sets.observe(Codec::Hevc, &annexb_au(&[&vps, &sps, &pps])),
        "an identical repeat is not a change"
    );
    assert!(
        sets.observe(Codec::Hevc, &annexb_au(&[&flipped_nal(&pps)])),
        "a replaced PPS is a change"
    );
    assert!(
        sets.observe(Codec::Hevc, &annexb_au(&[&flipped_nal(&vps)])),
        "a replaced VPS is a change"
    );
    assert_eq!(
        count_invalid_parameter_sets(
            Codec::Hevc,
            &annexb_au(&[
                &invalid_hevc_nal(&vps),
                &invalid_hevc_nal(&sps),
                &invalid_hevc_nal(&pps),
            ]),
        ),
        3,
        "one event per garbage VPS/SPS/PPS"
    );

    let mut bad = ParameterSets::default();
    assert!(!bad.observe(
        Codec::Hevc,
        &annexb_au(&[
            &invalid_hevc_nal(&vps),
            &invalid_hevc_nal(&sps),
            &invalid_hevc_nal(&pps),
        ]),
    ));
    assert!(bad.vps.current.is_none(), "garbage VPS never recorded");
    assert!(bad.sps.current.is_none(), "garbage SPS never recorded");
    assert!(bad.pps.current.is_none(), "garbage PPS never recorded");

    let (sps, pps, _) = real_avc_parameter_sets();
    let mut bad_avc = ParameterSets::default();
    let mut garbage_pps = pps.clone();
    garbage_pps[0] |= 0x80;
    let mut garbage_sps = sps.clone();
    garbage_sps[0] |= 0x80;
    assert_eq!(
        count_invalid_parameter_sets(Codec::H264, &annexb_au(&[&garbage_sps, &garbage_pps])),
        2,
        "one event per garbage AVC SPS/PPS"
    );
    assert!(!bad_avc.observe(Codec::H264, &annexb_au(&[&garbage_pps])));
    assert!(
        bad_avc.pps.current.is_none(),
        "garbage AVC PPS never recorded"
    );
}

#[test]
fn hevc_seed_probe_copies_all_three_parameter_sets() {
    let (vps, sps, pps) = real_hevc_parameter_sets();
    let mut sets = ParameterSets::default();
    sets.observe(Codec::Hevc, &annexb_au(&[&vps, &sps, &pps]));
    let mut probe = ConfigProbe::Hevc {
        vps: None,
        sps: None,
        pps: None,
        hdr_sei: Vec::new(),
    };
    seed_probe_parameter_sets(&mut probe, &sets);
    match probe {
        ConfigProbe::Hevc {
            vps: v,
            sps: s,
            pps: p,
            ..
        } => {
            assert_eq!(v.as_deref(), Some(vps.as_slice()));
            assert_eq!(s.as_deref(), Some(sps.as_slice()));
            assert_eq!(p.as_deref(), Some(pps.as_slice()));
        }
        _ => panic!("expected an HEVC probe"),
    }
}

#[test]
fn hevc_finalize_probe_resolves_an_unseeded_probe_from_all_three_sets() {
    let (vps, sps, pps) = real_hevc_parameter_sets();
    let mut probe = ConfigProbe::Hevc {
        vps: None,
        sps: None,
        pps: None,
        hdr_sei: Vec::new(),
    };
    let data = annexb_au(&[&vps, &sps, &pps]);
    let (config, _, _) = finalize_probe(
        Codec::Hevc,
        &[],
        &mut probe,
        &data,
        &mut broadcast_bitstream::Findings::new(),
    )
    .expect("resolves");
    let CodecConfig::Hevc { config, .. } = config else {
        panic!("expected an HEVC config");
    };
    for nal_type in [H265_NAL_VPS, H265_NAL_SPS, H265_NAL_PPS] {
        assert!(
            config
                .config
                .arrays
                .iter()
                .any(|a| a.nal_unit_type == nal_type && !a.nalus.is_empty()),
            "array {nal_type} present"
        );
    }
}

#[test]
fn hevc_finalize_probe_keeps_a_seeded_set_over_a_later_valid_one() {
    let (vps, sps, pps) = real_hevc_parameter_sets();
    let seed_vps = flipped_nal(&vps);
    let seed_pps = flipped_nal(&pps);
    let seed_sps = hevc_sps_from("ts/hevc/main10.ts");
    assert_ne!(seed_sps, sps, "the seed must differ from the later set");
    let mut probe = ConfigProbe::Hevc {
        vps: Some(seed_vps.clone()),
        sps: Some(seed_sps.clone()),
        pps: Some(seed_pps.clone()),
        hdr_sei: Vec::new(),
    };
    let data = annexb_au(&[&vps, &sps, &pps]);
    let (config, _, _) = finalize_probe(
        Codec::Hevc,
        &[],
        &mut probe,
        &data,
        &mut broadcast_bitstream::Findings::new(),
    )
    .expect("resolves with the seeds");
    let CodecConfig::Hevc { config, .. } = config else {
        panic!("expected an HEVC config");
    };
    let array = |nal_type: u8| {
        config
            .config
            .arrays
            .iter()
            .find(|a| a.nal_unit_type == nal_type)
            .and_then(|a| a.nalus.first())
            .map(|n| n.get())
            .expect("array present")
    };
    assert_eq!(array(H265_NAL_VPS), seed_vps, "seeded VPS wins");
    assert_eq!(array(H265_NAL_SPS), seed_sps, "seeded SPS wins");
    assert_eq!(array(H265_NAL_PPS), seed_pps, "seeded PPS wins");
}

#[test]
fn h264_finalize_probe_keeps_a_seeded_set_over_a_later_valid_one() {
    let (seed_sps, seed_pps, _) = real_avc_parameter_sets();
    let avc = crate::rtp_sdp::avc_config_from_sprop("Z0IAKeKQFAe2AtwEBAaQeJEV,aM48gA==")
        .expect("sprop");
    let later_sps = avc.config.sps[0].get();
    let later_pps = avc.config.pps[0].get();
    assert_ne!(seed_sps, later_sps);
    let mut probe = ConfigProbe::H264 {
        sps: Some(seed_sps.clone()),
        pps: Some(seed_pps.clone()),
    };
    let data = annexb_au(&[later_sps, later_pps]);
    let (config, _, _) = finalize_probe(
        Codec::H264,
        &[],
        &mut probe,
        &data,
        &mut broadcast_bitstream::Findings::new(),
    )
    .expect("resolves");
    let CodecConfig::Avc { config, .. } = config else {
        panic!("expected AVC");
    };
    assert_eq!(config.config.sps[0].get(), seed_sps, "seeded SPS wins");
    assert_eq!(config.config.pps[0].get(), seed_pps, "seeded PPS wins");
}

#[test]
fn h264_finalize_probe_minimum_parameter_set_size_is_four() {
    let (_, pps, _) = real_avc_parameter_sets();
    let probe_with = |sps: Vec<u8>| ConfigProbe::H264 {
        sps: Some(sps),
        pps: Some(pps.clone()),
    };
    assert!(
        finalize_probe(
            Codec::H264,
            &[],
            &mut probe_with(vec![0x67, 0x42, 0x00, 0x1E]),
            &[],
            &mut broadcast_bitstream::Findings::new(),
        )
        .is_some()
    );
    assert!(
        finalize_probe(
            Codec::H264,
            &[],
            &mut probe_with(vec![0x67, 0x42, 0x00, 0x1E, 0x00]),
            &[],
            &mut broadcast_bitstream::Findings::new(),
        )
        .is_some()
    );
    assert!(
        finalize_probe(
            Codec::H264,
            &[],
            &mut probe_with(vec![0x67, 0x42, 0x00]),
            &[],
            &mut broadcast_bitstream::Findings::new(),
        )
        .is_none()
    );
}

fn mhas_config_packet(payload: &[u8]) -> Vec<u8> {
    const TYPE_CFG: u64 = 1;
    let extra = payload.len() as u64 - 0x7FF;
    let header = (TYPE_CFG << 37) | (0x7FF << 24) | (extra & 0xFF_FFFF);
    let mut out = header.to_be_bytes()[3..].to_vec();
    out.extend_from_slice(payload);
    out
}

#[test]
fn mpegh_config_at_the_16_bit_limit_is_accepted() {
    let payload = alloc::vec![0x0B; MPEGH_CONFIG_LEN_MAX];
    let data = mhas_config_packet(&payload);
    assert_eq!(
        find_mpegh3da_config(&data).map(<[u8]>::len),
        Some(MPEGH_CONFIG_LEN_MAX)
    );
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
        "exactly 65 535 config bytes is representable"
    );
}

// ── audit 22 round 2: caps, eviction and timestamp boundaries ──────────

#[test]
fn eviction_happens_only_one_byte_past_the_unattributed_cap() {
    let mut demux = StreamingTsDemux::new(test_limits());
    let pid = Pid::from_const(0x0200);
    demux.unattributed.insert(
        pid,
        VecDeque::from([PendingPacket {
            pusi: true,
            scrambled: false,
            gap: false,
            index: 0,
            payload: alloc::vec![0u8; MAX_UNATTRIBUTED_BYTES - PendingPacket::cost_of(0)],
        }]),
    );
    demux.unattributed_order.push_back(pid.value());
    demux.unattributed_bytes = MAX_UNATTRIBUTED_BYTES;
    demux.evict_unattributed();
    assert_eq!(
        demux.unattributed_bytes, MAX_UNATTRIBUTED_BYTES,
        "exactly at the cap is accepted"
    );
    demux.unattributed_bytes = MAX_UNATTRIBUTED_BYTES + 1;
    demux.evict_unattributed();
    assert_eq!(
        demux.unattributed_bytes, 1,
        "one byte over evicts a payload"
    );
    assert!(
        !demux.unattributed.contains_key(&pid),
        "the evicted PID's buffer is gone"
    );
}

#[test]
fn demand_saturates_one_packet_before_the_cap() {
    let mut demux = StreamingTsDemux::new(test_limits());
    demux.unattributed_bytes =
        MAX_UNATTRIBUTED_BYTES - PendingPacket::cost_of(TS_MAX_PAYLOAD_BYTES);
    assert!(!matches!(
        broadcast_core::stage::Stage::demand(&demux),
        broadcast_core::stage::Demand::Saturated
    ));
    demux.unattributed_bytes =
        MAX_UNATTRIBUTED_BYTES - PendingPacket::cost_of(TS_MAX_PAYLOAD_BYTES) + 1;
    assert!(matches!(
        broadcast_core::stage::Stage::demand(&demux),
        broadcast_core::stage::Demand::Saturated
    ));
}

#[test]
fn reinserting_a_track_past_the_end_appends_instead_of_panicking() {
    let mut demux = StreamingTsDemux::new(test_limits());
    let pid = Pid::from_const(0x0300);
    demux
        .register_new_es_at(pid, Codec::H264, Vec::new(), Some(7))
        .expect("out-of-range insertion appends");
    assert_eq!(demux.codec_order, alloc::vec![pid]);
}

#[test]
fn removing_a_track_keeps_its_siblings() {
    let mut demux = StreamingTsDemux::new(test_limits());
    let a = Pid::from_const(0x0300);
    let b = Pid::from_const(0x0301);
    demux
        .register_new_es(a, Codec::H264, Vec::new())
        .expect("a");
    demux
        .register_new_es(b, Codec::H264, Vec::new())
        .expect("b");
    demux.remove_track(a).expect("remove a");
    assert_eq!(demux.codec_order, alloc::vec![b], "b survives a's removal");
}

#[test]
fn a_zero_span_is_not_an_observed_frame_period() {
    let (sps, pps, _) = real_avc_parameter_sets();
    let idr = [0x65u8, 0x88, 0x84, 0x01];
    let aus = alloc::vec![annexb_au(&[&sps, &pps, &idr]); 3];
    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&avc_ts_over(&aus)).expect("feed");
    while demux.poll_event().is_some() {}
    let stream = demux.streams.get_mut(&ES_PID_UNDER_TEST).expect("stream");
    stream.last_stamped_dts = Some(100);
    stream.units_since_stamped = 0;
    stream.pending_rebase = false;
    stream.recent_steps.clear();
    stream.frame_period = None;
    let pes = pes_packet(ES_STREAM_ID_VIDEO, 100, Some(100), &aus[0]);
    let mut events = VecDeque::new();
    let mut epoch = ProgramEpoch::default();
    on_completed_pes(
        stream,
        ES_PID_UNDER_TEST,
        None,
        &bytes::Bytes::copy_from_slice(&pes),
        &mut epoch,
        &mut events,
    )
    .expect("first");
    on_completed_pes(
        stream,
        ES_PID_UNDER_TEST,
        None,
        &bytes::Bytes::copy_from_slice(&pes),
        &mut epoch,
        &mut events,
    )
    .expect("second");
    assert!(
        !stream.recent_steps.contains(0),
        "a zero span is not evidence of cadence"
    );
    assert_eq!(stream.frame_period, None);
}

#[test]
fn an_unstamped_pes_masks_the_fallback_back_onto_33_bits() {
    let (sps, pps, _) = real_avc_parameter_sets();
    let idr = [0x65u8, 0x88, 0x84, 0x02];
    let au = annexb_au(&[&sps, &pps, &idr]);
    let mut demux = StreamingTsDemux::new(test_limits());
    demux
        .feed(&avc_ts_over(&alloc::vec![au.clone(); 3]))
        .expect("feed");
    while demux.poll_event().is_some() {}
    let stream = demux.streams.get_mut(&ES_PID_UNDER_TEST).expect("stream");
    stream.fallback = (
        broadcast_common::clock33::WRAP_33BIT - 10,
        broadcast_common::clock33::WRAP_33BIT - 10,
    );
    stream.frame_period = Some(20);
    stream.has_any = true;
    stream.last_stamped_dts = None;
    stream.pending_rebase = false;
    let pes = pes_packet_untimed(ES_STREAM_ID_VIDEO, &au);
    let mut events = VecDeque::new();
    let mut epoch = ProgramEpoch::default();
    on_completed_pes(
        stream,
        ES_PID_UNDER_TEST,
        None,
        &bytes::Bytes::copy_from_slice(&pes),
        &mut epoch,
        &mut events,
    )
    .expect("unstamped");
    assert_eq!(stream.fallback.0, 10, "prev + step mod 2^33");
    assert!(stream.fallback.0 < broadcast_common::clock33::WRAP_33BIT);
}

// ── audit 22 round 2: probe limits and E-AC-3 probe helpers ────────────

#[test]
fn probe_limit_constants_are_the_documented_literals() {
    assert_eq!(MAX_PROBE_BACKLOG_BYTES, 4_194_304);
    assert_eq!(STUCK_HEAD_OWN_BYTES, 2_097_152);
    assert_eq!(
        StreamingTsDemux::new(test_limits()).stuck_head_input_packets(),
        22_310
    );
    assert_eq!(EAC3_PROBE_TAIL_MAX, 65_552);
}

#[test]
fn audio_probe_window_gates_on_the_framing() {
    let tail = alloc::vec![0xAAu8; 4];
    let mpeg = mp2_frame(0);
    assert_eq!(
        audio_probe_window(Codec::MpegAudio(false), &tail, &mpeg),
        None,
        "a header in the latest payload alone cannot improve"
    );
    let no_sync = alloc::vec![0u8; 32];
    assert_eq!(
        audio_probe_window(Codec::MpegAudio(false), &tail, &no_sync),
        Some([tail.as_slice(), &no_sync[..AUDIO_PROBE_BOUNDARY_BYTES]].concat())
    );
    assert_eq!(
        audio_probe_window(Codec::Eac3, &tail, &[0x11, 0x22, 0x33]),
        Some([tail.as_slice(), &[0x11u8, 0x22, 0x33]].concat())
    );
}

#[test]
fn eac3_probe_tail_starts_at_the_independent_frame_and_respects_its_cap() {
    let frame = eac3_frame(0);
    let mut junk = alloc::vec![0x11u8; 50_000];
    junk.extend_from_slice(&frame);
    assert_eq!(eac3_probe_tail(&junk), frame, "from the first frame");

    let mut oversize = frame.clone();
    oversize.resize(EAC3_PROBE_TAIL_MAX + 1, 0x00);
    let kept = eac3_probe_tail(&oversize);
    assert!(
        kept.is_empty(),
        "a window past the cap is dropped, got {} bytes",
        kept.len()
    );

    assert_eq!(
        audio_probe_next_tail(Codec::Eac3, &[], &frame),
        frame,
        "the E-AC-3 arm is not the generic 16-byte window"
    );
}

#[test]
fn the_first_independent_eac3_frame_skips_dependent_and_bad_crc_frames() {
    let dep = eac3_dependent_frame(0);
    let ind = eac3_frame(0);
    let data = [dep.as_slice(), ind.as_slice()].concat();
    assert_eq!(
        first_eac3_independent_offset(&data, false),
        Some(dep.len()),
        "a dependent frame is not an independent start"
    );

    let mut good = eac3_frame(0);
    test_harness::ac3::stamp_crc2(&mut good);
    let mut bad = good.clone();
    let at = bad.len() - 10;
    bad[at] ^= 0xFF;
    let data = [bad.as_slice(), good.as_slice()].concat();
    assert_eq!(
        first_eac3_independent_offset(&data, true),
        Some(bad.len()),
        "the bad-crc frame is skipped when crc is required"
    );
    assert_eq!(
        first_eac3_independent_offset(&data, false),
        Some(0),
        "without crc the header alone is enough"
    );
    assert_eq!(
        first_eac3_independent_offset(&good, true),
        Some(0),
        "a good whole frame is accepted with crc"
    );
}

