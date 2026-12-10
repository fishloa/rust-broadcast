/// A same-length, different-bytes SPS is exactly one update.
#[test]
fn same_length_sps_change_raises_exactly_one_update() {
    let (sps, pps, _) = real_avc_parameter_sets();
    let mut other = sps.clone();
    let last = other.len() - 1;
    other[last] ^= 0x01;
    let aus = vec![
        annexb_au(&[&sps, &pps, &[0x65, 0x88, 0x84, 1]]),
        annexb_au(&[&other, &pps, &[0x65, 0x88, 0x84, 2]]),
        annexb_au(&[&other, &pps, &[0x65, 0x88, 0x84, 3]]),
    ];
    let bytes = avc_ts_over(&aus);
    let (n, base) = events_chunked(&bytes, bytes.len());
    assert_eq!(n, 1);
    for chunk in [1usize, 7, 187, 188, 189, 1000] {
        assert_eq!(events_chunked(&bytes, chunk).1, base, "chunk {chunk}");
    }
}

/// A PPS-only change is also a real config change and must raise one.
#[test]
fn a_changed_pps_raises_exactly_one_update() {
    let (sps, pps, _) = real_avc_parameter_sets();
    // Same SPS, different PPS: flip a byte in the PPS payload.
    let mut other_pps = pps.clone();
    let last = other_pps.len() - 1;
    other_pps[last] ^= 0x55;
    assert_ne!(other_pps, pps, "the two PPS really differ");

    let aus = vec![
        annexb_au(&[&sps, &pps, &[0x65, 0x88, 0x84, 0x01]]),
        annexb_au(&[&sps, &other_pps, &[0x65, 0x88, 0x84, 0x02]]),
        slice_only_au(0x03),
    ];
    let bytes = avc_ts_over(&aus);
    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&bytes).expect("valid timing");
    demux.finish().expect("valid timing");
    let updates = std::iter::from_fn(|| demux.poll_event())
        .filter(|e| matches!(e, DemuxEvent::TrackUpdated(_)))
        .count();
    assert_eq!(
        updates, 1,
        "a changed PPS is a config change, so exactly one TrackUpdated"
    );
}

/// r04-W51: a broadcast stream changes its parameter sets mid-flight
/// routinely (an SD↔HD ad break, a re-encode, a multiplex reconfiguration).
/// Codec config recovery used to be single-shot for the life of the stream,
/// so the track kept the *first* `avcC` and the init segment described a
/// stream that had stopped being sent; a decoder then fails from the change
/// onwards. The fixture is a real two-resolution capture (see
/// `../fixtures/ts/PROVENANCE.md`), demuxed through the streaming core so the
/// `TrackUpdated` event is observable.
///
/// The second half is the anti-spam half: the same fixture shows the
/// encoder repeating its parameter sets on every keyframe, and an
/// *unchanged* repeat must emit nothing.
#[test]
fn mid_stream_config_change_emits_track_updated_once_and_only_when_it_changes() {
    let path = test_fixtures::path("ts/h264-two-resolutions.ts");
    let bytes =
        std::fs::read(&path).unwrap_or_else(|e| panic!("read fixture {}: {e}", path.display()));

    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&bytes).expect("valid timing");
    demux.finish().expect("valid timing");

    let mut added: Option<(u32, u16, u16)> = None;
    let mut updates: Vec<(u32, u16, u16)> = Vec::new();
    while let Some(event) = demux.poll_event() {
        match event {
            DemuxEvent::TrackAdded(spec) => {
                if let CodecConfig::Avc { width, height, .. } = spec.config {
                    added = Some((spec.track_id.value(), width, height));
                }
            }
            DemuxEvent::TrackUpdated(spec) => {
                if let CodecConfig::Avc { width, height, .. } = spec.config {
                    updates.push((spec.track_id.value(), width, height));
                }
            }
            _ => {}
        }
    }

    let (track_id, w0, h0) = added.expect("the fixture has one AVC track");
    assert_eq!(
        (w0, h0),
        (320, 240),
        "the first half of the fixture is 320x240 (ffprobe oracle)"
    );
    assert_eq!(
        updates.len(),
        1,
        "the config changes exactly once in this fixture (320x240 -> 640x480); the encoder's repeated, unchanged SPS must not raise more. Got {updates:?}"
    );
    assert_eq!(
        updates[0],
        (track_id, 640, 480),
        "TrackUpdated must carry the *new* config, on the same track id"
    );
}

/// The AAC half of r04-W51: `channel_configuration` is a Table 1.19
/// *index*, not a channel count. Configuration 7 is eight channels (7.1)
/// and 0 means the mapping is in-band (a `program_config_element` in the
/// raw data stream), which this crate does not decode — so no count is
/// fabricated for it.
///
/// Real ADTS headers, built by this crate's own spec-correct encoder
/// (`aac_asc::build_adts_header`), fed through the demux as a real AAC
/// PID.
#[test]
fn adts_channel_configuration_is_mapped_through_table_1_19() {
    /// `sampling_frequency_index` 3 = 48000 Hz (ISO/IEC 14496-3 Table 1.16).
    const SFI_48000: u8 = 3;
    /// AAC-LC: `profile = audio_object_type - 1`.
    const ADTS_PROFILE_AAC_LC: u8 = 1;
    /// Table 1.19 configuration 7 (7.1, eight channels).
    const CONFIG_7_1: u8 = 7;
    /// Configuration 0: the mapping is carried in-band by a PCE.
    const CONFIG_IN_BAND: u8 = 0;

    for (config, expected) in [(CONFIG_7_1, 8u16), (CONFIG_IN_BAND, 0u16)] {
        let frame_len = (ADTS_HEADER_SIZE + 64) as u16;
        let mut au = broadcast_bitstream::aac_asc::build_adts_header(
            ADTS_PROFILE_AAC_LC,
            SFI_48000,
            config,
            frame_len,
        )
        .to_vec();
        au.resize(frame_len as usize, 0x21);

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
        let mut cc = 0u8;
        for i in 0..4 {
            let pes = pes_packet(ES_STREAM_ID_AUDIO, i * 1024, None, &au);
            let packets = pes_packets(ES_PID_UNDER_TEST, cc, &pes);
            cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
            input.extend_from_slice(&packets);
        }

        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&input).expect("valid timing");
        demux.finish().expect("valid timing");
        let channel_count = std::iter::from_fn(|| demux.poll_event())
            .find_map(|e| match e {
                DemuxEvent::TrackAdded(spec) => match spec.config {
                    CodecConfig::Aac { channel_count, .. } => Some(channel_count),
                    _ => None,
                },
                _ => None,
            })
            .expect("the AAC PID must resolve a track");
        assert_eq!(
            channel_count, expected,
            "ADTS channel_configuration {config} must map through Table 1.19"
        );
    }
}

// ── r04-W50: signalled discontinuity rebases the decode timeline ────────

/// A TS adaptation-field `discontinuity_indicator` marks "a sample of a new
/// system time clock" (ISO/IEC 13818-1 §2.4.3.5) — a splice, an encoder
/// switch, or a remultiplex. The new time base routinely starts *below* the
/// old one, and nothing in the 33-bit unroll can tell that from a genuine
/// backward jump within the range: `dts` then goes non-monotonic, violating
/// the IR's "samples in decode order with a non-decreasing absolute dts"
/// invariant and making every downstream muxer write negative deltas.
///
/// Real elementary-stream bytes from the committed `h264-aac.ts` fixture,
/// re-stamped onto two time bases 2 s apart, with the discontinuity
/// signalled exactly as a muxer does it: the bit set on an
/// adaptation-field-only packet, then the new base's PES packets.
#[test]
fn signalled_discontinuity_keeps_dts_monotonic() {
    /// First time base's anchor, 90 kHz ticks.
    const BASE_A_DTS: i64 = 90_000;
    /// Second time base's anchor, *below* the first on the wire clock —
    /// the ordinary splice shape (new content whose first stamp is
    /// earlier). Both bases sit in the same 33-bit period, so the unroll
    /// reads the step as a small backward jump rather than a wrap.
    const BASE_B_DTS: i64 = 9_000;
    const FRAME_PERIOD: i64 = 3600;
    /// Frames per time base.
    const FRAMES: usize = 12;
    /// Unwrapped clock modulus — the wire stamps below stay inside one
    /// period, so the values are unambiguous.
    const WRAP: i64 = 1i64 << 33;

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
    assert!(
        video.samples.len() >= FRAMES * 2,
        "fixture too small for two time bases"
    );

    // Annex-B access units, and a first access unit that still carries the
    // parameter sets (the fixture's real ES has no SPS outside those).
    let annexb: Vec<Vec<u8>> = video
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
        .collect();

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
        // The ES PID is the program's PCR_PID, so the indicator is
        // carried where §2.4.3.5 requires and scopes to this program.
        &pmt_body_with_pcr_pid(ES_PID_UNDER_TEST, STREAM_TYPE_AVC, ES_PID_UNDER_TEST),
    ));

    let push_au = |input: &mut Vec<u8>, cc: &mut u8, au: &[u8], dts: i64| {
        let wire = (dts.rem_euclid(WRAP)) as u64;
        let pes = pes_packet(ES_STREAM_ID_VIDEO, wire as i64, Some(wire as i64), au);
        let packets = pes_packets(ES_PID_UNDER_TEST, *cc, &pes);
        *cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
        input.extend_from_slice(&packets);
    };

    // Time base A.
    for i in 0..FRAMES {
        let au = annexb[i % annexb.len()].clone();
        push_au(
            &mut input,
            &mut cc,
            &au,
            BASE_A_DTS + i as i64 * FRAME_PERIOD,
        );
    }

    // The signalled discontinuity: an adaptation-field-only packet with
    // `discontinuity_indicator` set (§2.4.3.4 Table 2-6, bit 7 of the
    // flags byte) and no payload.
    {
        let af = [
            0x80u8, // discontinuity_indicator=1, nothing else
            0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, // stuffing
        ];
        let mut pkt = [0xFFu8; TS_PACKET_SIZE];
        pkt[0] = 0x47;
        pkt[1] = (ES_PID_UNDER_TEST.value() >> 8) as u8 & PID_HI_MASK;
        pkt[2] = (ES_PID_UNDER_TEST.value() & 0xFF) as u8;
        pkt[3] = 0x20 | (cc & 0x0F); // AFC=10: adaptation only, no payload
        pkt[4] = af.len() as u8;
        pkt[5..5 + af.len()].copy_from_slice(&af);
        input.extend_from_slice(&pkt);
        cc = cc.wrapping_add(1);
    }

    // Time base B, starting 2 s lower on the wire clock.
    for i in 0..FRAMES {
        let au = annexb[i % annexb.len()].clone();
        push_au(
            &mut input,
            &mut cc,
            &au,
            BASE_B_DTS + i as i64 * FRAME_PERIOD,
        );
    }

    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&input).expect("valid timing");
    demux.finish().expect("valid timing");
    let mut saw_signalled = false;
    let samples: Vec<Sample> = std::iter::from_fn(|| demux.poll_event())
        .filter_map(|e| match e {
            DemuxEvent::Discontinuity {
                kind: DiscontinuityKind::Signalled,
                ..
            } => {
                saw_signalled = true;
                None
            }
            DemuxEvent::Sample { sample, .. } => Some(sample),
            _ => None,
        })
        .collect();
    assert!(
        saw_signalled,
        "the adaptation-field discontinuity_indicator must surface as a Signalled Discontinuity"
    );
    let dts: Vec<i64> = samples
        .iter()
        .map(|s| s.timing.and_then(|t| t.dts()).expect("stamped dts"))
        .collect();
    assert!(
        dts.len() >= FRAMES,
        "expected one sample per access unit, got {}",
        dts.len()
    );
    assert!(
        dts.windows(2).all(|w| w[1] >= w[0]),
        "dts must stay monotonic across a signalled discontinuity; got {dts:?}"
    );
    // The rebase is *only* a lift: the second base's own intervals are
    // untouched, so the steps stay one frame period apart throughout.
    let steps: Vec<i64> = dts.windows(2).map(|w| w[1] - w[0]).collect();
    assert!(
        steps.iter().all(|&d| d == FRAME_PERIOD),
        "every decode step must remain one frame period; got {steps:?}"
    );
}

/// Three signalled discontinuities in a row: each new time base starts
/// *below* the previous one, so every lift compounds. The second attempt at
/// this fix compared an offset-free "previous" value against an
/// offset-bearing "next" one, so from the second discontinuity on the lift
/// was too small and `dts` stepped backwards again.
#[test]
fn three_signalled_discontinuities_keep_dts_monotonic() {
    /// Frame period, 90 kHz ticks.
    const FRAME_PERIOD: i64 = 3600;
    /// Frames per time base.
    const FRAMES: i64 = 6;
    /// The bases, each starting *below* the one before.
    const BASES: [i64; 3] = [90_000, 30_000, 5_000];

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
    let annexb: Vec<Vec<u8>> = video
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
        .collect();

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
        // The ES PID is the program's PCR_PID, so a
        // `discontinuity_indicator` on it rebases this program's streams
        // (§2.4.3.5).
        &pmt_body_with_pcr_pid(ES_PID_UNDER_TEST, STREAM_TYPE_AVC, ES_PID_UNDER_TEST),
    ));

    let push_au = |input: &mut Vec<u8>, cc: &mut u8, au: &[u8], dts: i64| {
        let wire = dts.rem_euclid(1i64 << 33) as u64;
        let pes = pes_packet(ES_STREAM_ID_VIDEO, wire as i64, Some(wire as i64), au);
        let packets = pes_packets(ES_PID_UNDER_TEST, *cc, &pes);
        *cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
        input.extend_from_slice(&packets);
    };

    for base in BASES {
        for i in 0..FRAMES {
            let au = annexb[(i as usize) % annexb.len()].clone();
            push_au(&mut input, &mut cc, &au, base + i * FRAME_PERIOD);
        }
        // The signalled discontinuity packet (§2.4.3.4 Table 2-6: an
        // adaptation field, no payload, flags bit 7 set).
        let mut pkt = [0xFFu8; TS_PACKET_SIZE];
        pkt[0] = 0x47;
        pkt[1] = (ES_PID_UNDER_TEST.value() >> 8) as u8 & PID_HI_MASK;
        pkt[2] = (ES_PID_UNDER_TEST.value() & 0xFF) as u8;
        pkt[3] = 0x20 | (cc & 0x0F); // AFC=10, adaptation only
        pkt[4] = 8;
        pkt[5] = 0x80; // discontinuity_indicator
        input.extend_from_slice(&pkt);
        cc = cc.wrapping_add(1);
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
        dts.len() >= (BASES.len() as i64 * FRAMES) as usize - 3,
        "expected the access units of all three time bases, got {} (first few: {:?})",
        dts.len(),
        &dts[..dts.len().min(6)]
    );
    let steps: Vec<i64> = dts.windows(2).map(|w| w[1] - w[0]).collect();
    assert!(
        steps.iter().all(|&d| d > 0),
        "dts must be strictly increasing across every discontinuity; dts={dts:?} steps={steps:?}"
    );
}

/// A CC gap on a **continuation** packet misses 184 bytes of the access
/// unit being assembled, so that unit must be dropped and its neighbours
/// delivered unharmed. (The first W49 attempt set `current_pes_intact`
/// back to `true` unconditionally after every packet, so a gap followed by
/// any further continuation packet of the same unit was forgotten and the
/// truncated unit was delivered anyway.)
///
/// Units here are four TS packets long and the gap is placed in the
/// *middle*, so there really are continuation packets after it — which is
/// exactly what the old rule let clear the damage mark.
#[test]
fn cc_gap_on_a_continuation_drops_only_that_access_unit() {
    /// Each access unit spans four TS packets (a 9-byte PES header plus
    /// the body).
    const PACKETS_PER_AU: usize = 4;
    /// TS payload per packet.
    const PER_PACKET: usize = TS_PACKET_SIZE - 4;
    /// Bytes of PES header [`untimed_pes`] writes before the body.
    const PES_HEADER_BYTES: usize = 9;
    // Exactly `PACKETS_PER_AU` TS packets per PES: the header plus a body
    // sized to fill the rest precisely, so no stuffing is involved.
    let body_len = PACKETS_PER_AU * PER_PACKET - PES_HEADER_BYTES;
    let aus: Vec<Vec<u8>> = (0..3)
        .map(|i| (0..body_len).map(|b| ((b + i * 53) & 0xFF) as u8).collect())
        .collect();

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

    let mut cc = 0u8;
    let mut expected = Vec::new();
    for (i, au) in aus.iter().enumerate() {
        let pes = untimed_pes(ES_STREAM_ID_PRIVATE_DATA, au);
        let packets = pes_packets(ES_PID_UNDER_TEST, cc, &pes);
        let n = packets.len() / TS_PACKET_SIZE;
        assert_eq!(
            n, PACKETS_PER_AU,
            "AU {i} must span {PACKETS_PER_AU} packets"
        );
        if i == 1 {
            // Drop only packet 1 of this unit: packet 0 starts it and
            // packets 2.. follow the gap, so the old "clear the mark after
            // every packet" rule would forget the damage.
            input.extend_from_slice(&packets[..TS_PACKET_SIZE]);
            input.extend_from_slice(&packets[2 * TS_PACKET_SIZE..]);
        } else {
            input.extend_from_slice(&packets);
            expected.push(au.clone());
        }
        cc = cc.wrapping_add(n as u8);
    }

    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&input).expect("valid timing");
    demux.finish().expect("valid timing");
    let got: Vec<Vec<u8>> = std::iter::from_fn(|| demux.poll_event())
        .filter_map(|e| match e {
            DemuxEvent::Sample { sample, .. } => Some(sample.data.to_vec()),
            _ => None,
        })
        .collect();
    assert_eq!(
        got, expected,
        "only the unit whose middle packet was lost may be dropped"
    );
}

/// A CC jump exactly at a `payload_unit_start` does NOT damage the unit
/// that just completed, when that unit's own declared length was fully
/// received. This is the segment-concatenation case: every segment is
/// muxed independently, so the counter jumps at the seam while the last
/// unit of the previous segment is complete. Treating every such jump as
/// truncation dropped one access unit per boundary.
#[test]
fn cc_jump_at_a_pes_start_keeps_the_previous_complete_access_unit() {
    // A *bounded* PES (PES_packet_length != 0), which is what a private
    // data stream uses — the length is what proves completeness.
    let au1 = data_au(0x00);
    let au2 = data_au(0x80);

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

    let pes1 = untimed_pes(ES_STREAM_ID_PRIVATE_DATA, &au1);
    let pes2 = untimed_pes(ES_STREAM_ID_PRIVATE_DATA, &au2);
    let pkt1 = pes_packets(ES_PID_UNDER_TEST, 0, &pes1);
    assert_eq!(pkt1.len(), 2 * TS_PACKET_SIZE, "unit 1 spans two packets");
    // Unit 1 used counters 0 and 1; unit 2 restarts at 0 (a freshly muxed
    // segment always does), so the counter *jumps backwards* at exactly
    // the second unit's `payload_unit_start`.
    let pkt2 = pes_packets(ES_PID_UNDER_TEST, 0, &pes2);
    input.extend_from_slice(&pkt1);
    input.extend_from_slice(&pkt2);

    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&input).expect("valid timing");
    demux.finish().expect("valid timing");
    let got: Vec<Vec<u8>> = std::iter::from_fn(|| demux.poll_event())
        .filter_map(|e| match e {
            DemuxEvent::Sample { sample, .. } => Some(sample.data.to_vec()),
            _ => None,
        })
        .collect();
    assert_eq!(
        got,
        vec![au1.clone(), au2.clone()],
        "a counter jump at a `payload_unit_start` must not drop the previous unit when its declared length was fully received"
    );
}

/// An **unbounded** unit (`PES_packet_length == 0`, what every video PES
/// uses) whose own packets are all present survives a counter restart at
/// the next `payload_unit_start`. This is the segment-concatenation and
/// doubled-file seam: each piece is muxed independently, so its counter
/// begins wherever its own muxer started, and nothing inside the
/// completing unit was lost — a `payload_unit_start` *ends* that unit.
#[test]
fn cc_restart_at_a_pes_start_keeps_an_unbounded_unit() {
    let au1 = data_au(0x10);
    let au2 = data_au(0x90);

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

    let pes1 = unbounded_pes(ES_STREAM_ID_PRIVATE_DATA, &au1);
    let pes2 = unbounded_pes(ES_STREAM_ID_PRIVATE_DATA, &au2);
    let pkt1 = pes_packets_af_stuffed(ES_PID_UNDER_TEST, 0, &pes1);
    assert_eq!(pkt1.len(), 2 * TS_PACKET_SIZE, "unit 1 spans two packets");
    // Unit 2's counter restarts at 0, as an independently muxed segment's
    // does.
    let pkt2 = pes_packets(ES_PID_UNDER_TEST, 0, &pes2);
    input.extend_from_slice(&pkt1);
    input.extend_from_slice(&pkt2);

    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&input).expect("valid timing");
    demux.finish().expect("valid timing");
    let got: Vec<Vec<u8>> = std::iter::from_fn(|| demux.poll_event())
        .filter_map(|e| match e {
            DemuxEvent::Sample { sample, .. } => Some(sample.data.to_vec()),
            _ => None,
        })
        .collect();
    assert_eq!(
        got.len(),
        2,
        "both units are whole on the wire, so a counter restart between them must drop neither: {got:?}"
    );
    assert!(got[0].starts_with(&au1), "first unit preserved");
    assert!(got[1].starts_with(&au2), "second unit preserved");
}

/// The seam case for a **bounded** unit, checked through the real segmenter:
/// concatenating independently muxed segments must keep every access unit
/// of both. A counter restart at a `payload_unit_start` is not truncation.
#[test]
fn concatenated_segments_seam_keeps_every_access_unit() {
    use crate::collect::{Collected as Media, CollectedTrack as Track};
    use crate::pipeline::{CodecConfig, Sample, TrackSpec};
    use crate::rtp_sdp::avc_config_from_sprop;

    let frame_dur = VIDEO_TIMESCALE.get() / 25;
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
    let samples: Vec<Sample> = (0..6u32)
        .map(|i| {
            let nal = [0x65u8, 0xAA, i as u8];
            let mut data = (nal.len() as u32).to_be_bytes().to_vec();
            data.extend_from_slice(&nal);
            let dts = i64::from(i) * i64::from(frame_dur);
            Sample::new(data, Some(dts), Some(dts), Some(frame_dur), true)
        })
        .collect::<Result<Vec<_>>>()
        .expect("valid timing");
    let media = Media::new(vec![Track::new(spec, samples)], VIDEO_TIMESCALE);

    // Two separately muxed copies of the same track, concatenated as a
    // segmenter would emit (and as `transmux/tests/it/ts_hls.rs` does): each
    // begins with its own PAT/PMT and its own counter sequence.
    let segment = crate::ts_mux::mux_media_with(&media, Some(crate::DEFAULT_PSI_INTERVAL))
        .expect("mux to TS");
    let mut concatenated = segment.clone();
    concatenated.extend_from_slice(&segment);

    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&concatenated).expect("valid timing");
    demux.finish().expect("valid timing");
    let video_samples = std::iter::from_fn(|| demux.poll_event())
        .filter(|e| matches!(e, DemuxEvent::Sample { .. }))
        .count();
    assert_eq!(
        video_samples, 12,
        "a segment seam restarts the counter but loses nothing, so all 12 access units must survive"
    );
}

/// A gap *inside* an unbounded unit — on one of its own continuation
/// packets — still drops it: that packet's bytes provably belong to the
/// unit, and there is no declared length to show otherwise.
#[test]
fn cc_gap_inside_an_unbounded_unit_drops_it() {
    /// Bytes per TS payload.
    const PER_PACKET: usize = TS_PACKET_SIZE - 4;
    /// Four-packet unit, so a middle packet can be dropped.
    const PACKETS: usize = 4;
    /// Bytes of PES header [`unbounded_pes`] writes.
    const PES_HEADER_BYTES: usize = 9;

    let au: Vec<u8> = (0..PACKETS * PER_PACKET - PES_HEADER_BYTES)
        .map(|i| (i & 0xFF) as u8)
        .collect();
    let pes = unbounded_pes(ES_STREAM_ID_PRIVATE_DATA, &au);
    let packets = pes_packets(ES_PID_UNDER_TEST, 0, &pes);
    assert_eq!(packets.len(), PACKETS * TS_PACKET_SIZE);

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
    // Packet 0 starts the unit; packet 1 is lost; packets 2.. arrive.
    input.extend_from_slice(&packets[..TS_PACKET_SIZE]);
    input.extend_from_slice(&packets[2 * TS_PACKET_SIZE..]);

    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&input).expect("valid timing");
    demux.finish().expect("valid timing");
    let samples = std::iter::from_fn(|| demux.poll_event())
        .filter(|e| matches!(e, DemuxEvent::Sample { .. }))
        .count();
    assert_eq!(
        samples, 0,
        "a unit missing one of its own packets must not be delivered"
    );
}

/// A signalled discontinuity is **not** on its own a reason to drop a unit
/// (r04-W49 review, round 3). The rule is stated in
/// [`StreamingTsDemux::process_packet`]: a unit is damaged only by a
/// continuity-counter gap on one of *its own* packets, or by a bounded PES
/// arriving short of its declared length. The indicator only says the
/// source's byte stream changes *here* — a normal HLS or splice seam has an
/// intact last unit of the old segment immediately before it, and dropping
/// that unit lost one access unit at every seam.
///
/// The fixture is deliberately **unbounded** (`PES_packet_length == 0`, the
/// ordinary video shape): a bounded PES carries its own completeness proof,
/// so it cannot distinguish "the indicator dropped it" from "the length did
/// not add up". Two whole units are followed by a third, with the indicator
/// on the packet that ends unit 2 and starts unit 3.
#[test]
fn signalled_discontinuity_does_not_drop_the_unit_it_ends() {
    /// Continuity counter of the packet that carries the indicator: unit 2
    /// used counters 1 and 2, so the indicator continues at 3.
    const SIGNALLED_CC: u8 = 3;
    let au1 = data_au(0x20);
    let au2 = data_au(0xA0);
    let au3 = data_au(0xF0);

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

    // Unbounded units, two TS packets each, all present.
    let mut cc = 0u8;
    for au in [&au1, &au2] {
        let pes = unbounded_pes(ES_STREAM_ID_PRIVATE_DATA, au);
        let packets = pes_packets(ES_PID_UNDER_TEST, cc, &pes);
        assert_eq!(
            packets.len(),
            2 * TS_PACKET_SIZE,
            "each unit spans two packets"
        );
        input.extend_from_slice(&packets);
        cc = cc.wrapping_add(2);
    }
    // The packet that starts unit 3 carries the indicator
    // (§2.4.3.5): `afc` '11', an 8-byte adaptation field, flags bit 7.
    let pes3 = unbounded_pes(ES_STREAM_ID_PRIVATE_DATA, &au3);
    input.extend_from_slice(&pes_packets_with_discontinuity(
        ES_PID_UNDER_TEST,
        SIGNALLED_CC,
        &pes3,
    ));

    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&input).expect("valid timing");
    demux.finish().expect("valid timing");
    let got: Vec<Vec<u8>> = std::iter::from_fn(|| demux.poll_event())
        .filter_map(|e| match e {
            DemuxEvent::Sample { sample, .. } => Some(sample.data.to_vec()),
            _ => None,
        })
        .collect();
    assert_eq!(
        got.len(),
        3,
        "every unit here is whole on the wire, so the indicator on the              packet starting unit 3 must not drop anything: {got:?}"
    );
    for (i, (got_au, want)) in got.iter().zip([&au1, &au2, &au3]).enumerate() {
        assert!(got_au.starts_with(want), "unit {i} must be delivered whole");
    }
}

/// An **unbounded** unit that lost its tail packet is not delivered
/// truncated. H.222.0 gives an unbounded PES no length to prove the loss
/// (§2.4.3.3/§2.4.3.7), but a counter gap at the next `payload_unit_start`
/// after a packet that filled its whole payload is the signature of a lost
/// tail: an ended PES stops on a stuffed packet (see
/// [`cc_restart_at_a_pes_start_keeps_an_unbounded_unit`]). A **bounded**
/// PES is settled by its declared length instead
/// ([`cc_jump_at_a_pes_start_keeps_the_previous_complete_access_unit`]).
#[test]
fn unbounded_unit_missing_its_tail_packet_is_dropped_not_delivered_truncated() {
    let au1 = data_au(0x20);
    let au2 = data_au(0xA0);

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

    // Unit 1's packet 1 is lost; unit 2 starts on a counter that therefore
    // jumps. Unit 1 stopped on a full packet.
    let pes1 = unbounded_pes(ES_STREAM_ID_PRIVATE_DATA, &au1);
    let pkt1 = pes_packets(ES_PID_UNDER_TEST, 0, &pes1);
    input.extend_from_slice(&pkt1[..TS_PACKET_SIZE]);
    let pes2 = unbounded_pes(ES_STREAM_ID_PRIVATE_DATA, &au2);
    input.extend_from_slice(&pes_packets(ES_PID_UNDER_TEST, 2, &pes2));

    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&input).expect("valid timing");
    demux.finish().expect("valid timing");
    let got: Vec<Vec<u8>> = std::iter::from_fn(|| demux.poll_event())
        .filter_map(|e| match e {
            DemuxEvent::Sample { sample, .. } => Some(sample.data.to_vec()),
            _ => None,
        })
        .collect();
    assert_eq!(got.len(), 1, "only the whole unit is delivered");
    assert!(got[0].starts_with(&au2), "the surviving unit is unit 2");
}

// ── r04-W48: a PES with no PTS/DTS is interpolated, not re-stamped ─────

/// `PTS_DTS_flags == '00'` is legal (ISO/IEC 13818-1 §2.4.3.7) and the
/// 2.7.4 interval constraint only requires the stamps periodically, so a
/// video PID's access units routinely alternate stamped / unstamped. The
/// demux used to hand an unstamped access unit the *previous* one's
/// stamps verbatim, so every consecutive pair carried an identical `dts`:
/// the one-behind duration rule then gave the earlier of the pair
/// `duration = 0` and made the next stamped access unit absorb the whole
/// gap, producing zero-duration samples plus one long one.
///
/// Real elementary-stream bytes: the H.264 access units are the real
/// `Media` samples recovered from `fixtures/ts/h264-aac.ts` and re-emitted
/// through the crate's own `TsMuxStage` PES packetiser, with the timing flags
/// of every second PES cleared. The frame period is a real one (the
/// fixture's own 25 fps cadence, 3600 ticks of 90 kHz).
#[test]
fn unstamped_pes_access_unit_is_interpolated_not_restamped() {
    // Real H.264 access units from a committed capture.
    let mut path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.push("..");
    path.push("fixtures");
    path.push("ts");
    path.push("h264-aac.ts");
    let source =
        std::fs::read(&path).unwrap_or_else(|e| panic!("read fixture {}: {e}", path.display()));
    let media = crate::collect::media_from_ts(&source).expect("demux h264-aac.ts");

    /// Frame period of the fixture's video track, in 90 kHz ticks — the
    /// real cadence `TsMuxStage` stamps its PES headers from.
    const FRAME_PERIOD: i64 = 3600;
    const UNSTAMPED_EVERY: usize = 2;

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

    let video = media
        .tracks
        .iter()
        .find(|t| matches!(t.config(), CodecConfig::Avc { .. }))
        .expect("h264-aac.ts has an AVC track");
    let source_dts0 = video.samples[0]
        .timing
        .and_then(|t| t.dts())
        .expect("the fixture's AVC track is stamped");
    let mut headers = 0usize;
    for (i, sample) in video.samples.iter().enumerate() {
        // The demux wants Annex B in each access unit; `TsMuxStage` writes
        // length-prefixed samples, so rebuild the Annex B form from the
        // sample's own NALs.
        let mut au = Vec::new();
        let nals = broadcast_bitstream::annexb::iter_length_prefixed_nals(&sample.data)
            .expect("TsMuxStage writes valid 4-byte-length NAL prefixes");
        for nal in nals {
            au.extend_from_slice(&[0x00, 0x00, 0x00, 0x01]);
            au.extend_from_slice(nal);
        }
        // A constant, decode-ordered 90 kHz clock: the fixture's real
        // cadence (3600 ticks per access unit), anchored at its own first
        // dts. Both stamps are present on a stamped PES and neither is on
        // an unstamped one — the exact `PTS_DTS_flags` '11' / '00'
        // alternation §2.4.3.7 permits.
        // The first two access units must be stamped: the period is only
        // measurable from a stamped pair, and an unstamped access unit
        // arriving before then has nothing to interpolate from (the
        // documented fallback, exercised separately below).
        let stamped = i < UNSTAMPED_EVERY || i % UNSTAMPED_EVERY == 0;
        let dts = source_dts0 + i as i64 * FRAME_PERIOD;
        let pes = if stamped {
            pes_packet(ES_STREAM_ID_VIDEO, dts, Some(dts), &au)
        } else {
            pes_packet_untimed(ES_STREAM_ID_VIDEO, &au)
        };
        headers += 1;
        let packets = pes_packets(ES_PID_UNDER_TEST, cc, &pes);
        cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
        input.extend_from_slice(&packets);
    }
    assert!(
        video.samples.len() >= 20,
        "fixture too small for a meaningful interpolation test"
    );

    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&input).expect("valid timing");
    demux.finish().expect("valid timing");
    let samples: Vec<Sample> = std::iter::from_fn(|| demux.poll_event())
        .filter_map(|e| match e {
            DemuxEvent::Sample { sample, .. } => Some(sample),
            _ => None,
        })
        .collect();
    assert_eq!(
        samples.len(),
        headers,
        "one sample per fed access unit (video is one AU per PES here)"
    );

    // The dts series must advance by exactly one frame period per access
    // unit. The pre-fix behaviour gave every unstamped access unit the
    // previous one's dts, so the series alternated 0 / 3600 steps.
    let dts: Vec<i64> = samples
        .iter()
        .map(|s| s.timing.and_then(|t| t.dts()).expect("video dts"))
        .collect();
    let steps: Vec<i64> = dts.windows(2).map(|w| w[1] - w[0]).collect();
    assert!(
        steps.iter().all(|&d| d == FRAME_PERIOD),
        "every decode step must be one frame period ({FRAME_PERIOD} ticks); got {steps:?}"
    );
    assert!(
        samples
            .iter()
            .all(|s| s.timing.and_then(|t| t.duration()) == Some(FRAME_PERIOD as u32)),
        "no zero-duration sample may survive interpolation; durations: {:?}",
        samples
            .iter()
            .map(|s| s.timing.and_then(|t| t.duration()))
            .collect::<Vec<_>>()
    );
}

// ── Audio re-anchor threshold (issue B5) ───────────────────────────────

/// One 44.1 kHz stereo AAC-LC access unit: a real ADTS header (built by
/// this crate's own `aac_asc::build_adts_header`, ISO/IEC 13818-7 §6.2,
/// `sampling_frequency_index = 4` = 44100 Hz) plus filler payload. Content
/// is irrelevant here — this test is about the timestamp anchor, and
/// `emit_audio_au` only needs `split_adts_frames` to find the frame.
fn aac_44100_access_unit() -> Vec<u8> {
    /// AAC-LC: `profile = audio_object_type - 1 = 1`.
    const ADTS_PROFILE_AAC_LC: u8 = 1;
    /// `sampling_frequency_index` for 44100 Hz (ISO/IEC 14496-3 Table 1.16).
    const SFI_44100: u8 = 4;
    /// `channel_configuration` = 2 (stereo).
    const CHANNELS_STEREO: u8 = 2;
    const PAYLOAD_BYTES: usize = 128;

    let frame_len = (ADTS_HEADER_SIZE + PAYLOAD_BYTES) as u16;
    let header = broadcast_bitstream::aac_asc::build_adts_header(
        ADTS_PROFILE_AAC_LC,
        SFI_44100,
        CHANNELS_STEREO,
        frame_len,
    );
    let mut au = header.to_vec();
    au.resize(ADTS_HEADER_SIZE + PAYLOAD_BYTES, 0x21);
    au
}

/// PROVENANCE: synthesised, deliberately. The case under test is a
/// **constant integer PES increment** at 44.1 kHz, and no committed
/// capture here carries one — `fixtures/ts/h264-aac.ts` is 48 kHz, where
/// 1024 samples is exactly 1920 ticks of 90 kHz and this class of drift
/// cannot occur at all. The ADTS frames come from the crate's own
/// spec-correct header builder, not hand-written bytes.
///
/// The bug (issue B5 follow-up): the threshold was one intrinsic sample
/// period — 3 ticks at 44.1 kHz — while `1024/44100 s` is `2089.795…`
/// ticks, so a muxer stamping the rounded constant `2090` drifts `+0.204…`
/// ticks per frame *on a perfectly continuous stream* and crossed the
/// threshold roughly every 15 frames. `TimelineReanchored` was pure noise
/// and the anchor was effectively inert.
#[test]
fn constant_increment_44100_aac_emits_no_timeline_reanchor() {
    /// What a muxer that rounds `1024 * 90000 / 44100` to an integer emits.
    const PES_INCREMENT_TICKS: i128 = 2090;
    const SAMPLE_RATE: Timescale = broadcast_core::timescale!(44_100);
    /// ~11.6 s of audio. Accumulated drift here is ~102 ticks: far past
    /// the old 3-tick threshold (which would have fired ~34 times), far
    /// short of the 1800-tick (20 ms) bound the fix derives.
    const FRAMES: i128 = 500;

    let au = aac_44100_access_unit();
    let mut anchor = AudioAnchor::default();
    let mut events: VecDeque<DemuxEvent> = VecDeque::new();
    for n in 0..FRAMES {
        let ts = n * PES_INCREMENT_TICKS;
        emit_audio_au(
            &AudioKind::Aac,
            SAMPLE_RATE,
            &mut anchor,
            &bytes::Bytes::copy_from_slice(&au),
            ts,
            ts,
            TrackId::new(1),
            EventProvenance::default(),
            &mut events,
        )
        .expect("valid timing");
    }

    assert!(
        events
            .iter()
            .any(|e| matches!(e, DemuxEvent::Sample { .. })),
        "sanity: the synthesised ADTS frames must actually split into samples"
    );
    let reanchors = events
        .iter()
        .filter(|e| {
            matches!(
                e,
                DemuxEvent::Discontinuity {
                    kind: DiscontinuityKind::TimelineReanchored { .. },
                    ..
                }
            )
        })
        .count();
    assert_eq!(
        reanchors, 0,
        "a constant-increment 44.1 kHz stream is continuous — the \
         rounding drift a real muxer accrues by construction must never be \
         reported as a discontinuity"
    );
}

/// The other half of the threshold contract: a **genuine** timeline gap
/// (an encoder restart / splice) must still be reported, exactly once.
#[test]
fn a_real_timeline_gap_emits_exactly_one_reanchor() {
    const PES_INCREMENT_TICKS: i128 = 2090;
    const SAMPLE_RATE: Timescale = broadcast_core::timescale!(44_100);
    const FRAMES_BEFORE: i128 = 50;
    const FRAMES_AFTER: i128 = 50;
    /// Two seconds of 90 kHz — orders of magnitude past any muxer drift.
    const GAP_TICKS: i128 = 180_000;

    let au = aac_44100_access_unit();
    let mut anchor = AudioAnchor::default();
    let mut events: VecDeque<DemuxEvent> = VecDeque::new();
    let emit = |ts: i128, anchor: &mut AudioAnchor, events: &mut VecDeque<DemuxEvent>| {
        emit_audio_au(
            &AudioKind::Aac,
            SAMPLE_RATE,
            anchor,
            &bytes::Bytes::copy_from_slice(&au),
            ts,
            ts,
            TrackId::new(1),
            EventProvenance::default(),
            events,
        )
        .expect("valid timing");
    };
    for n in 0..FRAMES_BEFORE {
        emit(n * PES_INCREMENT_TICKS, &mut anchor, &mut events);
    }
    let resume = FRAMES_BEFORE * PES_INCREMENT_TICKS + GAP_TICKS;
    for n in 0..FRAMES_AFTER {
        emit(resume + n * PES_INCREMENT_TICKS, &mut anchor, &mut events);
    }

    let reanchors = events
        .iter()
        .filter(|e| {
            matches!(
                e,
                DemuxEvent::Discontinuity {
                    kind: DiscontinuityKind::TimelineReanchored { .. },
                    ..
                }
            )
        })
        .count();
    assert_eq!(
        reanchors, 1,
        "one genuine gap must produce exactly one TimelineReanchored — not \
         zero (the anchor silently absorbing a real splice) and not one \
         per following access unit"
    );
    let step = events
        .iter()
        .find_map(|e| match e {
            DemuxEvent::Discontinuity {
                kind: DiscontinuityKind::TimelineReanchored { step },
                ..
            } => Some(*step),
            _ => None,
        })
        .expect("the gap is reported");
    assert_eq!(step.timescale(), VIDEO_TIMESCALE);
    assert!(
        (step.ticks() - GAP_TICKS as i64).abs() <= PES_INCREMENT_TICKS as i64,
        "a forward gap reports the signed distance it moved: {step}"
    );
}

/// `split_adts_frames` must resync across PES payloads that don't start
/// on a frame sync (issue #638 — the same defect reported for MP2, see
/// `mpeg_legacy.rs`'s `mpeg_audio_resyncs_across_pes_boundaries`, applies
/// identically to ADTS). Builds a real ADTS elementary stream from the
/// real captured AAC frames in `fixtures/ts/h264-aac.ts` (re-synthesizing
/// each frame's ADTS header from the track's real recovered config, the
/// same way [`build_es_payload`] does for muxing), then re-chunks it at a
/// fixed size that does not align to any real AAC frame length.
#[test]
fn adts_resyncs_across_pes_boundaries() {
    let mut path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.push("..");
    path.push("fixtures");
    path.push("ts");
    path.push("h264-aac.ts");
    let ts_bytes =
        std::fs::read(&path).unwrap_or_else(|e| panic!("read fixture {}: {e}", path.display()));

    let media = crate::collect::media_from_ts(&ts_bytes).expect("demux h264-aac.ts");
    let audio = media
        .tracks
        .iter()
        .find(|t| matches!(t.config(), CodecConfig::Aac { .. }))
        .expect("h264-aac.ts has an AAC track");
    let esds = match audio.config() {
        CodecConfig::Aac { esds, .. } => esds,
        _ => unreachable!(),
    };
    let dsi = esds
        .es_descriptor
        .decoder_config
        .as_ref()
        .and_then(|dc| dc.decoder_specific_info.as_ref())
        .expect("AAC esds carries a DecoderSpecificInfo");
    let asc = AudioSpecificConfig::parse(&dsi.data).expect("parse real AudioSpecificConfig");

    // Real ADTS ES: real captured AAC frame bytes, each with a freshly
    // synthesized (but spec-correct, config-derived) ADTS header.
    let mut es: Vec<u8> = Vec::new();
    for s in &audio.samples {
        let frame_len = (ADTS_HEADER_SIZE + s.data.len()) as u16;
        let hdr = asc
            .to_adts_header(frame_len)
            .expect("build real ADTS header");
        es.extend_from_slice(&hdr);
        es.extend_from_slice(&s.data);
    }
    assert!(
        audio.samples.len() >= 10,
        "fixture too small to be a meaningful resync test"
    );

    // Re-chunk at a fixed size (a realistic broadcast audio PES payload
    // size, several frames' worth) with no relation to any real AAC
    // frame length (~292 bytes average here), so PES payload boundaries
    // land mid-frame (issue #638).
    const CHUNK: usize = 2000;
    let mut recovered = 0usize;
    let mut off = 0usize;
    while off < es.len() {
        let end = (off + CHUNK).min(es.len());
        recovered += split_frames_with_tail::<AdtsSync>(
            &es[off..end],
            &mut broadcast_bitstream::Findings::new(),
        )
        .frames()
        .len();
        off = end;
    }

    // Before the #638-style fix, `split_adts_frames` bails at the first
    // byte that isn't a syncword and never resyncs, so only the chunks
    // that happen to start exactly on a frame boundary by chance yield
    // anything -- effectively none, for a chunk size unrelated to frame
    // length. Resync must recover the large majority of the real frames.
    assert!(
        recovered * 2 >= audio.samples.len(),
        "resync must recover most real AAC frames across misaligned \
         chunks (got {recovered} of {} real frames)",
        audio.samples.len()
    );
}

/// Loads the real AudioSpecificConfig recovered from `fixtures/ts/h264-aac.ts`
/// plus its real per-frame AAC payloads, for building real (but
/// re-headered) ADTS test frames — same real source `adts_resyncs_across_pes_boundaries`
/// uses.
fn real_aac_asc_and_samples() -> (AudioSpecificConfig, Vec<Vec<u8>>) {
    let mut path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.push("..");
    path.push("fixtures");
    path.push("ts");
    path.push("h264-aac.ts");
    let ts_bytes =
        std::fs::read(&path).unwrap_or_else(|e| panic!("read fixture {}: {e}", path.display()));

    let media = crate::collect::media_from_ts(&ts_bytes).expect("demux h264-aac.ts");
    let audio = media
        .tracks
        .into_iter()
        .find(|t| matches!(t.config(), CodecConfig::Aac { .. }))
        .expect("h264-aac.ts has an AAC track");
    let esds = match audio.config() {
        CodecConfig::Aac { esds, .. } => esds.clone(),
        _ => unreachable!(),
    };
    let dsi = esds
        .es_descriptor
        .decoder_config
        .as_ref()
        .and_then(|dc| dc.decoder_specific_info.as_ref())
        .expect("AAC esds carries a DecoderSpecificInfo")
        .clone();
    let asc = AudioSpecificConfig::parse(&dsi.data).expect("parse real AudioSpecificConfig");
    let samples: Vec<Vec<u8>> = audio.samples.iter().map(|s| s.data.to_vec()).collect();
    (asc, samples)
}

/// C11 (#1012): a CRC-protected ADTS frame (`protection_absent == 0`) is
/// 9 bytes of header (fixed+variable header, 7, plus `adts_error_check()`'s
/// 16-bit `crc_check`, 2 — ISO/IEC 13818-7 §6.2) before the raw data
/// block. No local tool can generate a real CRC-protected ADTS stream:
/// ffmpeg's `adts` muxer has no CRC-write option (`ffmpeg -h muxer=adts`
/// lists none) and always emits `protection_absent = 1`; TSDuck doesn't
/// encode audio at all. Per the fixture-first rule, this is hand-built
/// directly from that spec clause's field layout, using the crate's own
/// spec-cited `build_adts_header`/`parse_adts_header` for every OTHER
/// field (profile/sfi/channels/frame_length) and only overriding
/// `protection_absent` — the real payload bytes are the genuine captured
/// AAC frames from `fixtures/ts/h264-aac.ts`.
///
/// Before the fix, `emit_audio_au` always stripped a fixed 7 bytes, so
/// the emitted sample began with the 2 CRC bytes glued in front of the
/// real payload — this test's oracle is the exact real payload bytes
/// before they were wrapped, so that leak is directly visible as a
/// length/content mismatch.
#[test]
fn adts_crc_protected_frame_strips_crc_not_sample_data() {
    let (asc, samples) = real_aac_asc_and_samples();
    assert!(samples.len() >= 2, "fixture must carry several AAC frames");

    let mut events: VecDeque<DemuxEvent> = VecDeque::new();
    let mut anchor = AudioAnchor::default();
    let mut dts_uw: i128 = 0;
    for payload in samples.iter().take(5) {
        // ADTS_CRC_SIZE(2) accounted in frame_length, per §6.2's
        // frame_length = "length of this ADTS frame including headers
        // and error_check in bytes".
        let frame_len = (ADTS_HEADER_SIZE + ADTS_CRC_SIZE + payload.len()) as u16;
        let mut header = asc.to_adts_header(frame_len).expect("build ADTS header");
        header[1] &= !0x01; // protection_absent = 0 (CRC present)
        let mut au = header.to_vec();
        au.extend_from_slice(&[0x00, 0x00]); // crc_check (value irrelevant here)
        au.extend_from_slice(payload);

        emit_audio_au(
            &AudioKind::Aac,
            timescale(44_100),
            &mut anchor,
            &bytes::Bytes::copy_from_slice(&au),
            dts_uw as u64 as i128,
            dts_uw,
            TrackId::new(1),
            EventProvenance::default(),
            &mut events,
        )
        .expect("valid timing");
        dts_uw += AAC_SAMPLES_PER_FRAME as i128;
    }

    let emitted: Vec<Vec<u8>> = events
        .iter()
        .filter_map(|e| match e {
            DemuxEvent::Sample { sample, .. } => Some(sample.data.to_vec()),
            _ => None,
        })
        .collect();
    assert_eq!(emitted.len(), 5, "one sample per CRC-protected ADTS frame");
    for (i, (got, want)) in emitted.iter().zip(samples.iter().take(5)).enumerate() {
        assert_eq!(
            got, want,
            "sample {i}: CRC bytes must not leak into (or truncate) the real payload"
        );
    }
}

/// C11 (#1012): `number_of_raw_data_blocks_in_frame > 0` (a legal,
/// if rare, ADTS encoding — several AAC frames packed into one ADTS
/// frame) must scale the emitted sample's duration by the number of
/// raw data blocks, not always assume one. Same real-data provenance
/// and same "no local tool" note as the CRC test above (ffmpeg's own
/// AAC encoders never emit `number_of_raw_data_blocks_in_frame > 0`
/// either); two real captured AAC frames are concatenated into a single
/// ADTS frame's raw-data area to build a real (if hand-assembled at the
/// framing level) 2-block frame.
#[test]
fn adts_multi_raw_data_block_duration_is_multiplied() {
    let (asc, samples) = real_aac_asc_and_samples();
    assert!(samples.len() >= 2, "fixture must carry several AAC frames");

    let mut combined = samples[0].clone();
    combined.extend_from_slice(&samples[1]);
    let frame_len = (ADTS_HEADER_SIZE + combined.len()) as u16;
    let mut header = asc.to_adts_header(frame_len).expect("build ADTS header");
    header[6] |= 0x01; // number_of_raw_data_blocks_in_frame = 1 (2 blocks)
    let mut au = header.to_vec();
    au.extend_from_slice(&combined);

    let mut events: VecDeque<DemuxEvent> = VecDeque::new();
    let mut anchor = AudioAnchor::default();
    emit_audio_au(
        &AudioKind::Aac,
        timescale(44_100),
        &mut anchor,
        &bytes::Bytes::copy_from_slice(&au),
        0,
        0,
        TrackId::new(1),
        EventProvenance::default(),
        &mut events,
    )
    .expect("valid timing");

    let emitted: Vec<(Vec<u8>, Option<u32>)> = events
        .iter()
        .filter_map(|e| match e {
            DemuxEvent::Sample { sample, .. } => Some((
                sample.data.to_vec(),
                sample.timing.and_then(|t| t.duration()),
            )),
            _ => None,
        })
        .collect();
    assert_eq!(
        emitted.len(),
        1,
        "the whole 2-raw-data-block frame is one emitted sample"
    );
    assert_eq!(
        emitted[0].0, combined,
        "both raw data blocks' real bytes must be present, undamaged"
    );
    assert_eq!(
        emitted[0].1,
        Some(AAC_SAMPLES_PER_FRAME * 2),
        "duration must be (num_raw_data_blocks + 1) * AAC_SAMPLES_PER_FRAME, not just 1024"
    );
}

/// Build an ADTS frame per ISO/IEC 13818-7 Tables 5-9 from `blocks`
/// (`blocks.len() - 1` = `number_of_raw_data_blocks_in_frame`), laying the
/// bytes out independently of the demuxer (`adts_frame_payload`): header,
/// then with `crc` the position table + header CRC + a per-block CRC word
/// after every block. CRC words are non-zero junk so any leak shows.
fn build_adts_frame(base: &[u8; 7], blocks: &[&[u8]], crc: bool) -> Vec<u8> {
    let n = blocks.len() - 1;
    let mut body = Vec::new();
    let mut positions = Vec::new();
    for (i, b) in blocks.iter().enumerate() {
        if i > 0 {
            positions.push(body.len() as u16); // offset from first block
        }
        body.extend_from_slice(b);
        if crc && n > 0 {
            body.extend_from_slice(&[0xC0 | i as u8, 0xDE]); // crc_check
        }
    }
    let mut tail = Vec::new();
    if crc {
        if n > 0 {
            for p in &positions {
                tail.extend_from_slice(&p.to_be_bytes());
            }
        }
        tail.extend_from_slice(&[0xBE, 0xEF]); // header-level crc_check
    }
    tail.extend_from_slice(&body);
    let frame_length = 7 + tail.len();
    assert!(frame_length < (1 << 13));
    let mut h = *base;
    if crc {
        h[1] &= !0x01; // protection_absent = 0
    } else {
        h[1] |= 0x01;
    }
    // frame_length: bits 30..43 of the header = h[3][1:0], h[4], h[5][7:5].
    h[3] = (h[3] & !0x03) | ((frame_length >> 11) & 0x03) as u8;
    h[4] = ((frame_length >> 3) & 0xFF) as u8;
    h[5] = (h[5] & 0x1F) | (((frame_length & 0x07) as u8) << 5);
    h[6] = (h[6] & !0x03) | n as u8;
    let mut out = h.to_vec();
    out.extend_from_slice(&tail);
    out
}

fn demux_one_adts_frame(au: &[u8]) -> Vec<(Vec<u8>, Option<u32>)> {
    let mut events: VecDeque<DemuxEvent> = VecDeque::new();
    let mut anchor = AudioAnchor::default();
    emit_audio_au(
        &AudioKind::Aac,
        timescale(44_100),
        &mut anchor,
        &bytes::Bytes::copy_from_slice(au),
        0,
        0,
        TrackId::new(1),
        EventProvenance::default(),
        &mut events,
    )
    .expect("valid timing");
    events
        .iter()
        .filter_map(|e| match e {
            DemuxEvent::Sample { sample, .. } => Some((
                sample.data.to_vec(),
                sample.timing.and_then(|t| t.duration()),
            )),
            _ => None,
        })
        .collect()
}

/// #1012: multi-raw-data-block ADTS frames, with and without CRC
/// (ISO/IEC 13818-7 §6.2 Tables 5-7), spec-laid-out synthetic blocks of
/// different lengths: the position table and every CRC word must be
/// stripped, leaving only the concatenated raw_data_block payloads.
#[test]
fn adts_multi_block_with_crc_strips_positions_and_crcs() {
    let (asc, _) = real_aac_asc_and_samples();
    let base = asc.to_adts_header(7).expect("base header");
    let all: [&[u8]; 4] = [
        &[0x11; 5],
        &[0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x28],
        &[0x33; 3],
        &[0x44; 9],
    ];
    for n_blocks in 1..=4usize {
        for crc in [false, true] {
            let blocks = &all[..n_blocks];
            let au = build_adts_frame(&base, blocks, crc);
            let got = demux_one_adts_frame(&au);
            assert_eq!(got.len(), 1, "n_blocks={n_blocks} crc={crc}");
            let want: Vec<u8> = blocks.concat();
            assert_eq!(got[0].0, want, "n_blocks={n_blocks} crc={crc}");
            assert_eq!(
                got[0].1,
                Some(AAC_SAMPLES_PER_FRAME * n_blocks as u32),
                "n_blocks={n_blocks} crc={crc}"
            );
        }
    }
}

/// #1012: real AAC frames from `h264-aac.ts` re-framed as multi-block
/// CRC-protected ADTS frames must demux to exactly the same bytes as the
/// original single-block frames, concatenated.
#[test]
fn adts_multi_block_crc_reframed_real_aac_is_byte_identical() {
    let (asc, samples) = real_aac_asc_and_samples();
    let base = asc.to_adts_header(7).expect("base header");
    for n_blocks in 2..=4usize {
        let mut checked = 0;
        for chunk in samples.chunks_exact(n_blocks).take(20) {
            let blocks: Vec<&[u8]> = chunk.iter().map(|v| v.as_slice()).collect();
            let au = build_adts_frame(&base, &blocks, true);
            let got = demux_one_adts_frame(&au);
            assert_eq!(got.len(), 1);
            assert_eq!(got[0].0, chunk.concat(), "n_blocks={n_blocks}");
            checked += 1;
        }
        assert!(checked >= 5, "fixture too small ({checked} groups)");
    }
}

/// #1012: a malformed position table never rejects the frame; it degrades
/// to stripping only the header-level CRC and position table.
#[test]
fn adts_multi_block_crc_bad_position_table_degrades_not_rejects() {
    let (asc, _) = real_aac_asc_and_samples();
    let base = asc.to_adts_header(7).expect("base header");
    let mut au = build_adts_frame(&base, &[&[0x11; 6], &[0x22; 6]], true);
    // position[1] (bytes 7..9) -> out of range
    au[7] = 0x7F;
    au[8] = 0xFF;
    let got = demux_one_adts_frame(&au);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].0.len(), au.len() - (7 + 2 + 2));
}

/// Every DVB descriptor-disambiguated `stream_type` (`0x06`/`0x15`) with
/// a recognised Dolby/DTS descriptor reclassifies from opaque data to the
/// matching audio codec (issue #641). The end-to-end E-AC-3 case (real
/// captured syncframes, full PMT-parse-through-sample-recovery path) is
/// covered by `transmux/tests/it/dolby.rs`'s
/// `dvb_0x06_enhanced_ac3_descriptor_classifies_as_eac3`; this covers the
/// other two descriptor tags at the classification-function level.
#[test]
fn refine_with_descriptors_recognises_every_dolby_dts_tag() {
    let ac3_desc = [DESC_TAG_AC3, 1, 0x40];
    assert_eq!(
        Codec::Data(STREAM_TYPE_PES_PRIVATE)
            .refine_with_descriptors(STREAM_TYPE_PES_PRIVATE, &ac3_desc),
        Codec::Ac3
    );

    let dts_desc = [DESC_TAG_DTS, 1, 0x00];
    assert_eq!(
        Codec::Data(STREAM_TYPE_METADATA_PES)
            .refine_with_descriptors(STREAM_TYPE_METADATA_PES, &dts_desc),
        Codec::Dts,
        "0x15 (metadata in PES) is also descriptor-disambiguated"
    );

    let eac3_desc = [DESC_TAG_ENHANCED_AC3, 1, 0x00];
    assert_eq!(
        Codec::Data(STREAM_TYPE_PES_PRIVATE)
            .refine_with_descriptors(STREAM_TYPE_PES_PRIVATE, &eac3_desc),
        Codec::Eac3
    );
}

/// A `0x06`/`0x15` stream with no Dolby/DTS descriptor (e.g. DVB
/// subtitles, tag `0x59`) must stay opaque data, not be misclassified as
/// audio.
#[test]
fn refine_with_descriptors_leaves_non_audio_0x06_as_data() {
    const DESC_TAG_SUBTITLING: u8 = 0x59;
    let subtitle_desc = [DESC_TAG_SUBTITLING, 3, 0x65, 0x6E, 0x67];
    assert_eq!(
        Codec::Data(STREAM_TYPE_PES_PRIVATE)
            .refine_with_descriptors(STREAM_TYPE_PES_PRIVATE, &subtitle_desc),
        Codec::Data(STREAM_TYPE_PES_PRIVATE)
    );
}

/// An ES_info loop ending in one stray Dolby/DTS tag byte (no length
/// byte) carries no such descriptor: the stream stays private data
/// (#4458).
#[test]
fn a_lone_trailing_audio_tag_byte_does_not_reclassify_the_stream() {
    for tag in [DESC_TAG_AC3, DESC_TAG_ENHANCED_AC3, DESC_TAG_DTS] {
        let es_info = [0x0A, 4, b'e', b'n', b'g', 0x00, tag];
        assert_eq!(
            Codec::Data(STREAM_TYPE_PES_PRIVATE)
                .refine_with_descriptors(STREAM_TYPE_PES_PRIVATE, &es_info),
            Codec::Data(STREAM_TYPE_PES_PRIVATE),
            "tag 0x{tag:02X}"
        );
    }
}

fn dovi_es_info(profile_word: u16, flags: u16, dependency: Option<u16>) -> Vec<u8> {
    let mut es = vec![0x05, 4, b'D', b'O', b'V', b'I'];
    let mut body = vec![1u8, 0];
    body.extend_from_slice(&((profile_word << 9) | flags).to_be_bytes());
    if let Some(pid) = dependency {
        body.extend_from_slice(&(pid << 3).to_be_bytes());
    }
    body.push(0x10);
    es.push(dvb_si::descriptors::dovi_video_stream::TAG);
    es.push(body.len() as u8);
    es.extend_from_slice(&body);
    es
}

#[test]
fn dovi_hevc_reclassification_needs_base_layer_and_hevc_profile() {
    let classify = |es: &[u8]| {
        Codec::Data(STREAM_TYPE_PES_PRIVATE)
            .refine_with_descriptors(STREAM_TYPE_PES_PRIVATE, es)
    };
    let bl_rpu = 0b101;
    assert_eq!(classify(&dovi_es_info(8, bl_rpu, None)), Codec::Hevc);
    assert_eq!(
        classify(&dovi_es_info(10, bl_rpu, None)),
        Codec::Data(STREAM_TYPE_PES_PRIVATE),
        "profile 10 is not HEVC"
    );
    let el_rpu_only = 0b110;
    assert_eq!(
        classify(&dovi_es_info(7, el_rpu_only, Some(0x101))),
        Codec::Data(STREAM_TYPE_PES_PRIVATE),
        "an EL-only PID is not a standalone HEVC track"
    );
}

/// A `stream_type` outside the descriptor-disambiguated set (`0x06`/
/// `0x15`) must never be reclassified, even if its ES_info descriptor
/// loop happens to contain a Dolby/DTS tag byte -- the descriptor scan
/// only applies to the two `stream_type`s DVB actually disambiguates this
/// way.
#[test]
fn refine_with_descriptors_ignores_other_stream_types() {
    let eac3_desc = [DESC_TAG_ENHANCED_AC3, 1, 0x00];
    assert_eq!(
        Codec::H264.refine_with_descriptors(STREAM_TYPE_AVC, &eac3_desc),
        Codec::H264
    );
}

/// F1: a PID declared by two PMTs (an ordinary shared audio/subtitle
/// component across programs in a DVB multiplex) must not be torn down
/// just because *one* declaring PMT reclassifies its codec while the
/// other program's declaration is unchanged — `apply_pmt_diff`'s
/// codec-changed branch must consult the same `es_declarers` refcount the
/// "removed" branch already does. Must fail before the fix: without the
/// check, `remove_track` ran unconditionally on a codec change,
/// destroying the shared track (new `track_id`, spurious
/// `TrackRemoved`/`TrackAdded`) even though the other program's
/// `applied_es` still lists it.
///
/// Also exercises the decided conflict policy for the two-programs/
/// different-codecs case (documented on the fix): reclassification is
/// refused while any other declarer remains, and only proceeds once this
/// PMT is the *last* declarer.
#[test]
fn codec_change_on_shared_pid_does_not_tear_down_other_program_track() {
    const PMT_A: u16 = 0x1000;
    const PMT_B: u16 = 0x1001;
    const SHARED_PID: Pid = Pid::from_const(0x0050);
    const STREAM_TYPE: u8 = 0x7F; // opaque data, PES-carried (see `data_carriage`)

    let mut demux = StreamingTsDemux::new(test_limits());

    // PMT A declares the shared PID; PMT B declares it too (same codec).
    demux
        .apply_pmt_diff(
            Pid::from_const(PMT_A),
            &BTreeSet::new(),
            alloc::vec![(SHARED_PID, Codec::Data(STREAM_TYPE), Vec::new())],
        )
        .expect("valid timing");
    demux
        .apply_pmt_diff(
            Pid::from_const(PMT_B),
            &BTreeSet::new(),
            alloc::vec![(SHARED_PID, Codec::Data(STREAM_TYPE), Vec::new())],
        )
        .expect("valid timing");
    assert_eq!(
        demux.es_declarers.get(&SHARED_PID).map(|d| d.len()),
        Some(2),
        "both PMTs must be recorded as declarers of the shared PID"
    );

    // Promote it straight to `Live`, mirroring what real config recovery
    // would do: `ConfigProbe::Data` resolves on the very first access
    // unit (it needs no in-band header at all), so this is a faithful
    // shortcut, not a fabricated state.
    let carriage = data_carriage(STREAM_TYPE);
    assert_eq!(carriage, DataCarriage::Pes);
    demux.streams.get_mut(&SHARED_PID).unwrap().track =
        Some(TrackState::Parked(Box::new(ParkedTrack {
            config: CodecConfig::Data {
                identity: crate::ir::DataIdentity::Ts {
                    stream_type: STREAM_TYPE,
                    descriptors: Vec::new(),
                    carriage,
                },
            },
            timescale: VIDEO_TIMESCALE,
            kind: LiveKind::Data {
                pending: None,
                last_duration: 0,
            },
            backlog: Vec::new(),
        })));
    demux.try_promote_ready().expect("valid timing");
    let track_id_before = match demux.streams.get(&SHARED_PID).unwrap().track.as_ref() {
        Some(TrackState::Live(live)) => live.track_id,
        _ => panic!("expected the shared PID to be Live after promotion"),
    };
    while demux.poll_event().is_some() {} // drain TrackAdded — not under test here

    // PMT A reclassifies the PID's codec. PMT B's `applied_es` (the
    // diff baseline passed in on its own behalf) still lists the PID
    // unchanged — this call only ever represents PMT A's own view.
    let mut pmt_a_applied = BTreeSet::new();
    pmt_a_applied.insert(SHARED_PID);
    demux
        .apply_pmt_diff(
            Pid::from_const(PMT_A),
            &pmt_a_applied,
            alloc::vec![(SHARED_PID, Codec::Ac3, Vec::new())],
        )
        .expect("valid timing");

    // The shared track must survive, unchanged, with its original
    // track_id — PMT B still declares it, so PMT A's reclassification
    // alone must not tear it down.
    match demux
        .streams
        .get(&SHARED_PID)
        .and_then(|s| s.track.as_ref())
    {
        Some(TrackState::Live(live)) => assert_eq!(
            live.track_id, track_id_before,
            "shared track must keep its original track_id"
        ),
        _ => {
            panic!("expected the shared track to survive PMT A's reclassification, still Live")
        }
    }
    assert!(
        !demux
            .events
            .iter()
            .any(|ev| matches!(ev, DemuxEvent::TrackRemoved { .. })),
        "PMT A's reclassification must not remove a track PMT B still declares"
    );
    assert_eq!(
        demux.streams.get(&SHARED_PID).unwrap().codec,
        Codec::Data(STREAM_TYPE),
        "the existing classification wins while another declarer disagrees"
    );

    // Now PMT B drops its declaration entirely — PMT A becomes the sole
    // (last) declarer.
    let mut pmt_b_applied = BTreeSet::new();
    pmt_b_applied.insert(SHARED_PID);
    demux
        .apply_pmt_diff(Pid::from_const(PMT_B), &pmt_b_applied, Vec::new())
        .expect("valid timing");
    assert_eq!(
        demux.es_declarers.get(&SHARED_PID).map(|d| d.len()),
        Some(1),
        "PMT A must be the sole remaining declarer"
    );

    // PMT A reclassifies again: as the *last* declarer, the
    // teardown-and-rebuild now proceeds.
    demux
        .apply_pmt_diff(
            Pid::from_const(PMT_A),
            &pmt_a_applied,
            alloc::vec![(SHARED_PID, Codec::Aac, Vec::new())],
        )
        .expect("valid timing");
    assert!(
        demux
            .events
            .iter()
            .any(|ev| matches!(ev, DemuxEvent::TrackRemoved { .. })),
        "once PMT A is the last declarer, its reclassification must actually tear down \
         the old track"
    );
    assert_eq!(demux.streams.get(&SHARED_PID).unwrap().codec, Codec::Aac);
}

/// F3: re-registering a PID after a codec-changed teardown (issue F1's
/// `remove_track` + `register_new_es_at` pair) must preserve its original
/// PMT-declaration-order slot, not lose it to the back of `codec_order`/
/// `data_order` — the order backs `TrackAdded` emission order and gates
/// promotion (`try_promote_ready`), so losing the slot reorders both.
/// Must fail before the fix (the old `register_new_es` always appended).
#[test]
fn codec_change_reregistration_preserves_declaration_order_slot() {
    const PMT: u16 = 0x1000;
    const PID_X: Pid = Pid::from_const(0x0050);
    const PID_Y: Pid = Pid::from_const(0x0051);

    let mut demux = StreamingTsDemux::new(test_limits());
    demux
        .apply_pmt_diff(
            Pid::from_const(PMT),
            &BTreeSet::new(),
            alloc::vec![
                (PID_X, Codec::Data(0x06), Vec::new()),
                (PID_Y, Codec::Data(0x07), Vec::new()),
            ],
        )
        .expect("valid timing");
    assert_eq!(demux.data_order, alloc::vec![PID_X, PID_Y]);

    // PID X's stream_type changes (still opaque `Codec::Data`, so the
    // codec-changed teardown path runs) while PID Y is untouched.
    let mut old_applied = BTreeSet::new();
    old_applied.insert(PID_X);
    old_applied.insert(PID_Y);
    demux
        .apply_pmt_diff(
            Pid::from_const(PMT),
            &old_applied,
            alloc::vec![
                (PID_X, Codec::Data(0x08), Vec::new()),
                (PID_Y, Codec::Data(0x07), Vec::new()),
            ],
        )
        .expect("valid timing");

    assert_eq!(
        demux.data_order,
        alloc::vec![PID_X, PID_Y],
        "PID X must keep its original (first) declaration-order slot, not move to the back"
    );
    assert_eq!(demux.streams.get(&PID_X).unwrap().codec, Codec::Data(0x08));
}

// ── InputDegradation tests (issue #778) ─────────────────────────────────

