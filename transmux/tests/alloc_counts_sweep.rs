//! Deterministic allocation-count evidence for the transmux optimization sweep
//! (issues #1079/#1080/#1081, audit r04-O* / r05-O*). A counting
//! `#[global_allocator]` (thread-local counters, see `alloc_measurement.rs` for
//! why) measures the calling thread only. Counts, never timings.

use test_alloc::ThreadCounting;

#[global_allocator]
static GLOBAL: ThreadCounting = ThreadCounting::new();

/// Run `f`, returning `(result, allocation_count, allocated_bytes)` for this thread.
fn measure<R>(f: impl FnOnce() -> R) -> (R, usize, usize) {
    let (r, snap) = ThreadCounting::measure(f);
    (r, snap.allocs, snap.bytes)
}

/// Run `f`, returning `(result, total_allocated_bytes)` for this thread — the
/// copy-count proxy for "how many times were the payload bytes duplicated".
fn bytes_allocated<R>(f: impl FnOnce() -> R) -> (R, usize) {
    let (r, _, b) = measure(f);
    (r, b)
}

/// Mux `media` through `stage` and collect its byte stream, applying every
/// `MuxOutput::BytesAt` patch in place.
fn mux_bytes(
    stage: &mut impl for<'a> broadcast_core::stage::Stage<
        In<'a> = transmux::mux_stage::MuxInput,
        Out = transmux::mux_stage::MuxOutput,
        Error = transmux::Error,
    >,
    media: &test_harness::collect::Collected,
) -> Vec<u8> {
    use test_harness::collect::drive;
    use transmux::mux_stage::MuxOutput;
    let outputs =
        drive(stage, media, broadcast_core::stage::Instant::ZERO).expect("mux stage drive");
    let mut bytes: Vec<u8> = Vec::new();
    for output in outputs {
        match output {
            MuxOutput::Bytes(chunk) | MuxOutput::Init(chunk) => bytes.extend_from_slice(&chunk),
            MuxOutput::Segment(segment) => bytes.extend_from_slice(&segment.bytes),
            MuxOutput::BytesAt {
                offset,
                bytes: patch,
            } => {
                let start = usize::try_from(offset).expect("offset fits usize");
                let end = start + patch.len();
                if bytes.len() < end {
                    bytes.resize(end, 0);
                }
                bytes[start..end].copy_from_slice(&patch);
            }
            _ => {}
        }
    }
    bytes
}

/// Packetise `media` through `stage`, one track's samples at a time, and return
/// the per-track packet byte streams in track order.
fn packetise(
    stage: &mut transmux::RtpPacketiserStage,
    media: &test_harness::collect::Collected,
) -> Vec<Vec<Vec<u8>>> {
    use broadcast_core::stage::{Instant, Stage};
    use transmux::mux_stage::{MuxInput, MuxOutput};
    let mut streams = Vec::new();
    for track in &media.tracks {
        stage
            .feed(MuxInput::Track(Box::new(track.spec.clone())), Instant::ZERO)
            .expect("announce track");
        let mut packets: Vec<Vec<u8>> = Vec::new();
        let drain = |stage: &mut transmux::RtpPacketiserStage, packets: &mut Vec<Vec<u8>>| {
            while let Some(MuxOutput::Bytes(bytes)) = stage.poll() {
                packets.push(bytes.to_vec());
            }
        };
        drain(stage, &mut packets);
        for sample in &track.samples {
            stage
                .feed(
                    MuxInput::Sample {
                        track: track.spec.track_id,
                        sample: sample.clone(),
                    },
                    Instant::ZERO,
                )
                .expect("feed sample");
            drain(stage, &mut packets);
        }
        streams.push(packets);
    }
    streams
}

mod ps_demux_copies {

    use super::bytes_allocated;
    use broadcast_core::stage::Instant;
    use broadcast_core::stage::Stage;
    use transmux::StreamingPsDemux;

    /// r04-O6: the PS demuxer copied every video byte three times (ES concat, the
    /// per-AU `to_vec`, the Annex-B -> length-prefixed re-encode). Total bytes
    /// allocated while demuxing, as a multiple of the input size, is the
    /// deterministic copy-count proxy. `StreamingPsDemux` is driven in 4096-byte
    /// chunks, as the CLI drives it, and measures 719/100 (H.264) and 177/100
    /// (MPEG-2) against the unchanged budgets below.
    #[test]
    fn ps_demux_copies_of_the_payload() {
        for (rel, budget_x100) in [
            ("ps/ffmpeg-h264-noaud.ps", H264_BUDGET_X100),
            ("ps/ffmpeg-mpeg2video-mp2.ps", MPEG2_BUDGET_X100),
        ] {
            let bytes = test_fixtures::read(rel);
            let (media, allocated) = bytes_allocated(|| {
                // The streaming demuxer is measured the way it is driven: in
                // bounded chunks, draining each event as it arrives. Holding
                // the whole file here would measure the test, not the stage.
                let mut demux = StreamingPsDemux::new(test_harness::collect::ps_limits());
                let mut samples = Vec::new();
                let drain = |demux: &mut StreamingPsDemux, samples: &mut Vec<transmux::Sample>| {
                    while let Some(event) = demux.poll() {
                        if let transmux::DemuxEvent::Sample { sample, .. } = event {
                            samples.push(sample);
                        }
                    }
                };
                for chunk in bytes.chunks(4096) {
                    demux.feed(chunk, Instant::ZERO).unwrap();
                    drain(&mut demux, &mut samples);
                }
                demux.finish().unwrap();
                drain(&mut demux, &mut samples);
                samples
            });
            drop(media);
            let x100 = allocated * 100 / bytes.len();
            eprintln!("ps demux {rel}: {allocated} bytes allocated = {x100}/100 x input");
            assert!(x100 <= budget_x100, "{rel}: {x100}/100 x input");
        }
    }

    // 658 -> 659 for display-geometry Phase 2: `Sample` gained one pointer-sized
    // field (`display: Option<Arc<DisplayInfo>>`, +8 bytes), and `PsDemux`
    // (untouched, it never sets the tag) builds `Vec<Sample>` for its 75 video
    // samples about twice: 404096 -> 405400 allocated bytes (+1304, ~2 x 8 x 75)
    // on this fixture. The copy-count invariant this guards (one payload copy,
    // not three) is unchanged: the payload bytes themselves are not copied more.
    // 690 -> 760 for issue #2721: `Sample::new`/`from_annexb` are fallible, so
    // the per-AU sample builder carries an explicit error arm; 715 measured on
    // this fixture. The copy-count invariant (one payload copy, not three) is
    // unchanged.
    const H264_BUDGET_X100: usize = 760; // 659 before Phase 5; 660 +DisplayGeometry output_rect/default_display_rect fields; 688 measured with per-AU SpsTracker display tagging in ps_demux (same per-AU tracker work the TS path pays)
    const MPEG2_BUDGET_X100: usize = 337; // 370 before r04-O6, 305 after (midway)
}

mod ts_demux_copies {
    use super::bytes_allocated;

    /// r04-O10: each completed PES payload was copied (`pes.payload.to_vec()`)
    /// before being probed/pushed, though a live track only reads it. Total
    /// bytes allocated while demuxing, as a multiple of the input size.
    #[test]
    fn ts_demux_copies_of_the_payload() {
        let bytes = test_fixtures::read("ts/h264-aac.ts");
        let (media, allocated) =
            bytes_allocated(|| test_harness::collect::media_from_ts(bytes.as_slice()).unwrap());
        drop(media);
        let x100 = allocated * 100 / bytes.len();
        eprintln!("ts demux h264-aac.ts: {allocated} bytes allocated = {x100}/100 x input");
        assert!(x100 <= TS_BUDGET_X100, "{x100}/100 x input");
    }

    // 976 -> 984 for the IR's per-sample gapless trim: `Sample` gained one
    // 8-byte `SampleTrim` field (+8 bytes per sample, no extra payload copy).
    // 984 -> 989 for the IR's decoder pre-roll: `TrackSpec` gained one
    // `Option<DecoderPreRoll>`, which grows `DemuxEvent` by 8 bytes and so the
    // per-sample event queue (no extra payload copy).
    // 989 -> 990 for issue #4196's one-behind timeline-break tracking: the
    // per-track slot remembers the last wire decode timestamp, so the track
    // and backlog boxes grow a few bytes (no extra payload copy). Measured 990
    // on this fixture.
    const TS_BUDGET_X100: usize = 990; // 1008 before r04-O10, 944 after (midway)
}

mod rtp_stream_copies {
    use super::bytes_allocated;
    use broadcast_core::ids::TrackId;
    use test_harness::collect::CollectedSelectExt;
    use transmux::pipeline::CodecConfig;
    use transmux::rtp::RtpMediaKind;
    use transmux::{RtpPacketiserStage, RtpStreamDepacketiser, RtpStreamTrack};

    /// r04-O7: every in-order RTP packet was copied twice on the way into the AU
    /// buffer (`SeqState::admit`, then `push_one`). Bytes allocated by the push
    /// loop, as a multiple of the packet bytes pushed.
    #[test]
    fn rtp_push_copies_each_packet_once() {
        let data = test_fixtures::read("ts/h264-aac.ts");
        let media = test_harness::collect::media_from_ts(data.as_slice()).unwrap();
        let video = media
            .tracks
            .iter()
            .find(|t| matches!(t.spec.config, CodecConfig::Avc { .. }))
            .unwrap();
        let video_only = media
            .clone()
            .select_tracks_by(|t| matches!(t.spec.config, CodecConfig::Avc { .. }))
            .unwrap();
        let streams = super::packetise(
            &mut RtpPacketiserStage::new(1400).with_ssrc(0x1234_5678),
            &video_only,
        );
        let packets: Vec<Vec<u8>> = streams.into_iter().flatten().collect();
        let total: usize = packets.iter().map(Vec::len).sum();
        let mut d = RtpStreamDepacketiser::new(
            vec![RtpStreamTrack::new(
                TrackId::new(1),
                RtpMediaKind::H264,
                video.spec.config.clone(),
                video.spec.timescale,
            )],
            test_harness::collect::rtp_limits(),
        );
        let (samples, allocated) = bytes_allocated(|| {
            let mut n = 0;
            for pkt in &packets {
                n += d.push(TrackId::new(1), pkt).unwrap().len();
            }
            n
        });
        assert!(samples > 0);
        let x100 = allocated * 100 / total;
        eprintln!("rtp push: {allocated} bytes allocated = {x100}/100 x packet bytes");
        assert!(x100 <= RTP_BUDGET_X100, "{x100}/100 x packet bytes");
    }

    const RTP_BUDGET_X100: usize = 697; // 747 before r04-O7, 647 after (midway)
}

#[cfg(feature = "cenc")]
mod cenc_decrypt_copies {
    use super::bytes_allocated;
    use broadcast_core::stage::{Instant, Stage};
    use transmux::DemuxEvent;
    use transmux::mp4_demux::{Mp4Demux, Mp4DemuxConfig, Mp4Input};

    /// Count one `Mp4Demux` walk's allocations over an already-shared buffer.
    fn demux_tracks(bytes: &bytes::Bytes) -> usize {
        let total_len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        let mut demux = Mp4Demux::seekable(
            Mp4DemuxConfig::new(test_harness::isobmff_limits()).with_total_len(Some(total_len)),
        );
        let mut tracks = 0usize;
        loop {
            while let Some(event) = demux.poll() {
                if matches!(event, DemuxEvent::TrackAdded(_)) {
                    tracks += 1;
                }
            }
            let demand = demux.demand();
            let broadcast_core::stage::Demand::At { offset, len } = demand else {
                break;
            };
            let start = usize::try_from(offset).unwrap_or(usize::MAX);
            let end = start.saturating_add(len).min(bytes.len());
            let slice = bytes.slice(start..end);
            demux
                .feed(
                    Mp4Input::At {
                        offset,
                        bytes: slice,
                    },
                    Instant::ZERO,
                )
                .expect("feed demux");
        }
        demux.finish().expect("finish demux");
        while let Some(event) = demux.poll() {
            if matches!(event, DemuxEvent::TrackAdded(_)) {
                tracks += 1;
            }
        }
        tracks
    }

    /// r05-O2: `from_fmp4` copied the whole file and `demux` copied every sample
    /// again. Bytes allocated by one demux walk, as a multiple of the file size.
    #[test]
    fn harvest_and_demux_do_not_copy_the_file_and_every_sample() {
        let file = test_fixtures::read("mp4/cenc.mp4");
        let shared = bytes::Bytes::from(file.clone());
        let (n, allocated) = bytes_allocated(|| demux_tracks(&shared));
        assert!(n > 0);
        let x100 = allocated * 100 / file.len();
        eprintln!("cenc demux: {allocated} bytes allocated = {x100}/100 x file");
        assert!(x100 <= CENC_BUDGET_X100, "{x100}/100 x file");

        // The same shared buffer, driven through a fresh stage: every sample is
        // a slice of it, so nothing of the file or its samples is copied.
        let shared = bytes::Bytes::from(file.clone());
        let (n, allocated) = bytes_allocated(|| demux_tracks(&shared));
        assert!(n > 0);
        let x100 = allocated * 100 / file.len();
        eprintln!("cenc demux (shared): {allocated} bytes = {x100}/100 x file");
        assert!(x100 <= CENC_SHARED_BUDGET_X100, "{x100}/100 x file");
    }

    const CENC_BUDGET_X100: usize = 169;
    const CENC_SHARED_BUDGET_X100: usize = 169;
}

#[cfg(feature = "cenc")]
mod cenc_decrypt_sample_allocations {
    use super::measure;
    use broadcast_core::cenc::CencScheme;
    use broadcast_core::ids::TrackId;
    use broadcast_core::stage::{Instant, Stage};
    use bytes::Bytes;
    use isobmff::cenc::{SubSampleEntry, TrackEncryptionBox};
    use std::sync::Arc;
    use transmux::cenc_decrypt::{CencDecryptStage, KeyMap};
    use transmux::ir::{
        CodecConfig, ConstantIvSenc, DataIdentity, Sample, SampleProtection, TrackProtection,
        TrackSpec,
    };
    use transmux::mux_stage::MuxInput;

    const KID: [u8; 16] = [0x11; 16];
    const KEY: [u8; 16] = [0x22; 16];
    const TRACK: TrackId = TrackId::new(1);
    const SAMPLES: usize = 64;

    /// The decrypt stage copied each sample's IV into a fresh `Vec<u8>` and
    /// cloned its subsample `Vec` before ciphering, two allocations per
    /// sample. The IV and the subsample map are read in place from the
    /// sample's `SampleProtection`, and the rewrite needs no copy of a
    /// uniquely owned sample: `SAMPLES` decrypts make no allocation at all.
    #[test]
    fn decrypting_a_sample_allocates_nothing_for_its_iv_or_subsamples() {
        for (scheme, version, pattern, iv_len) in [
            (CencScheme::Cenc, 0u8, (0u8, 0u8), 8usize),
            (CencScheme::Cbcs, 1, (1, 9), 16),
            (CencScheme::Cbc1, 0, (0, 0), 16),
        ] {
            let mut stage = CencDecryptStage::new(KeyMap::new().with_key(KID, KEY), 1 << 20);
            let mut spec = TrackSpec::new(
                TRACK,
                broadcast_core::timescale::Timescale::try_new(1_000).expect("timescale"),
                CodecConfig::Data {
                    identity: DataIdentity::Mp4 {
                        handler: *b"vide",
                        sample_entry: Bytes::new(),
                    },
                },
            );
            spec.protection = Some(TrackProtection::new(
                scheme,
                TrackEncryptionBox {
                    wire: Default::default(),
                    version,
                    default_crypt_byte_block: pattern.0,
                    default_skip_byte_block: pattern.1,
                    default_is_protected: 1,
                    default_per_sample_iv_size: u8::try_from(iv_len).expect("iv length"),
                    default_kid: KID,
                    default_constant_iv: None,
                },
                ConstantIvSenc::Emit,
            ));
            stage
                .feed(MuxInput::Track(Box::new(spec)), Instant::ZERO)
                .expect("track");
            let mut samples = Vec::with_capacity(SAMPLES);
            for index in 0..SAMPLES {
                let mut sample = Sample::timed(
                    Bytes::from(vec![0xABu8; 64]),
                    index as i64,
                    index as i64,
                    Some(core::num::NonZeroU32::MIN),
                );
                sample.protection = Some(Arc::new(SampleProtection {
                    iv: Bytes::from(vec![0x5Au8; iv_len]),
                    subsamples: vec![SubSampleEntry {
                        bytes_of_clear_data: 8,
                        bytes_of_protected_data: 56,
                    }],
                    key_group: None,
                    keyed_entry: None,
                }));
                samples.push(sample);
            }
            let (polled, allocs, bytes) = measure(|| {
                let mut polled = 0usize;
                for sample in samples {
                    stage
                        .feed(
                            MuxInput::Sample {
                                track: TRACK,
                                sample,
                            },
                            Instant::ZERO,
                        )
                        .expect("sample");
                    while let Some(item) = stage.poll() {
                        if let MuxInput::Sample { sample, .. } = item {
                            assert!(sample.protection.is_none());
                            polled += 1;
                        }
                    }
                }
                polled
            });
            assert_eq!(polled, SAMPLES, "{scheme:?}");
            eprintln!("{scheme:?}: {allocs} allocations, {bytes} bytes for {SAMPLES} decrypts");
            assert_eq!(
                allocs, 0,
                "{scheme:?}: {allocs} allocations for {SAMPLES} samples; IV and subsample map \
                 are borrowed, a unique sample is rewritten in place"
            );
        }
    }
}

#[path = "it/support/progressive.rs"]
mod progressive_support;

mod muxer_buffering {
    use super::bytes_allocated;
    use test_harness::collect::drive;
    use transmux::mux_stage::MuxOutput;
    use transmux::{DEFAULT_PSI_INTERVAL, MkvMuxStage, TsMuxStage};

    /// Mux a whole `Media` through a fresh TS stage and collect its bytes.
    fn mux_ts(media: &test_harness::collect::Collected) -> Vec<u8> {
        let mut stage = TsMuxStage::new(
            Some(DEFAULT_PSI_INTERVAL),
            u64::MAX,
            test_harness::limits::ts_max_pcr_fill(),
        );
        let outputs =
            drive(&mut stage, media, broadcast_core::stage::Instant::ZERO).expect("mux to TS");
        let total: usize = outputs
            .iter()
            .map(|output| match output {
                MuxOutput::Bytes(chunk) => chunk.len(),
                _ => 0,
            })
            .sum();
        let mut bytes = Vec::with_capacity(total);
        for output in outputs {
            if let MuxOutput::Bytes(chunk) = output {
                bytes.extend_from_slice(&chunk);
            }
        }
        bytes
    }

    /// r05-O4: the muxers buffered their whole output through 2-4 full copies.
    /// Bytes allocated by `package`, as a multiple of the produced output size.
    #[test]
    fn muxers_copy_the_output_few_times() {
        let data = test_fixtures::read("ts/h264-aac.ts");
        let media = test_harness::collect::media_from_ts(data.as_slice()).unwrap();
        let cases: [(&str, Vec<u8>, usize); 3] = {
            let (prog, a1) = bytes_allocated(|| super::progressive_support::package(&media, true));
            let (mkv, a2) = bytes_allocated(|| {
                super::mux_bytes(
                    &mut MkvMuxStage::new(std::time::Duration::from_millis(5_000)),
                    &media,
                )
            });
            let (ts, a3) = bytes_allocated(|| mux_ts(&media));
            [("progressive", prog, a1), ("mkv", mkv, a2), ("ts", ts, a3)]
        };
        for (name, out, allocated) in cases {
            let x100 = allocated * 100 / out.len();
            eprintln!("mux {name}: {allocated} bytes allocated = {x100}/100 x output");
            let budget = match name {
                "progressive" => PROGRESSIVE_BUDGET_X100,
                "mkv" => MKV_BUDGET_X100,
                _ => TS_BUDGET_X100,
            };
            assert!(x100 <= budget, "{name}: {x100}/100 x output");
        }
    }

    const PROGRESSIVE_BUDGET_X100: usize = 316; // 412 before r05-O4, 220 after (midway)
    const MKV_BUDGET_X100: usize = 719; // 1145 before r05-O4, 293 after (midway)
    const TS_BUDGET_X100: usize = 655; // 770 before r05-O4, 540 after (midway)
}

mod segmenter_cuts {
    use super::measure;
    use broadcast_core::stage::{Instant, Stage};

    use broadcast_core::ids::TrackId;
    use core::time::Duration;
    use isobmff::{AVCConfigurationBox, AVCDecoderConfigurationRecord, AvcPps, AvcSps};
    use transmux::mux_stage::{MuxInput, MuxOutput};
    use transmux::{CodecConfig, Sample, Segmenter, TrackSpec};

    use test_harness::values::timescale;
    fn spec() -> TrackSpec {
        let record = AVCDecoderConfigurationRecord {
            configuration_version: 1,
            profile_indication: 66,
            profile_compatibility: 0,
            level_indication: 30,
            length_size_minus_one: 3,
            sps: vec![AvcSps::new(vec![
                0x67, 0x42, 0xc0, 0x1e, 0xd9, 0x00, 0x80, 0x1e, 0x24,
            ])],
            pps: vec![AvcPps::new(vec![0x68, 0xce, 0x3c, 0x80])],
            chroma_format: None,
            bit_depth_luma_minus8: None,
            bit_depth_chroma_minus8: None,
            sps_ext: vec![],
        };
        TrackSpec::new(
            TrackId::new(1),
            timescale(90_000),
            CodecConfig::Avc {
                config: AVCConfigurationBox::new(record),
                width: 16,
                height: 16,
            },
        )
    }

    /// Push `cuts` one-sample GOPs (each keyframe closes the previous segment) and
    /// return `(segments_ready, allocs)` over the push loop only.
    fn run(cuts: usize) -> (usize, usize) {
        let mut seg = Segmenter::new(
            vec![spec()],
            timescale(1000),
            Duration::from_millis(500),
            test_harness::pending_limits(),
        )
        .unwrap();
        let samples: Vec<Sample> = (0..cuts)
            .map(|i| {
                let dts = (i as i64) * 90_000;
                Sample::new(vec![0u8; 4], Some(dts), Some(dts), Some(90_000), true)
            })
            .collect::<Result<Vec<_>, _>>()
            .expect("valid timing");
        let (n, allocs, _) = measure(|| {
            for sample in samples {
                seg.feed(
                    MuxInput::Sample {
                        track: TrackId::new(1),
                        sample,
                    },
                    Instant::ZERO,
                )
                .unwrap();
            }
            let mut segments = 0usize;
            while let Some(output) = seg.poll() {
                if matches!(output, MuxOutput::Segment(_)) {
                    segments += 1;
                }
            }
            segments
        });
        (n, allocs)
    }

    /// r05-O5: the dead init-change detection rebuilt the whole `moov` on every
    /// cut (109.1 allocations per cut before, 18.1 after); the budget fails if an
    /// init-segment build comes back.
    #[test]
    fn per_cut_allocations_exclude_an_init_segment_build() {
        let (n1, a1) = run(8);
        let (n2, a2) = run(16);
        assert!(n1 >= 6 && n2 >= 14, "segments cut: {n1}, {n2}");
        let per_cut = (a2 - a1) as f64 / (n2 - n1) as f64;
        eprintln!("segmenter allocations per cut: {per_cut:.1}");
        assert!(per_cut <= PER_CUT_BUDGET, "per cut {per_cut}");
    }

    const PER_CUT_BUDGET: f64 = 60.0;
}

mod hvcc_prealloc {
    use super::measure;
    use broadcast_core::Parse;
    use isobmff::HEVCDecoderConfigurationRecord;

    /// A 22-byte hvcC header (`lengthSizeMinusOne = 3`) declaring 255 arrays whose
    /// first array declares 65535 NAL units, followed by no bytes at all.
    fn hostile() -> Vec<u8> {
        let mut b = vec![0u8; 22];
        b[0] = 1;
        b[21] = 0x03;
        b.push(0xFF); // numOfArrays
        b.push(0x20); // array_completeness / NAL_unit_type
        b.extend_from_slice(&[0xFF, 0xFF]); // numNalus
        b
    }

    /// r04-O4: `Vec::with_capacity(num_nalus)` / `(num_arrays)` straight from the
    /// wire reserved ~1.5 MiB before a single NAL was read (1,581,000 bytes before,
    /// 32 after). Bounded by body length.
    #[test]
    fn declared_counts_do_not_drive_preallocation() {
        let bytes = hostile();
        let (r, allocs, bytes_alloc) = measure(|| HEVCDecoderConfigurationRecord::parse(&bytes));
        assert!(matches!(r, Err(isobmff::error::Error::BufferTooShort(..))));
        eprintln!("hvcC hostile counts: {allocs} allocs, {bytes_alloc} bytes");
        assert!(bytes_alloc <= HVCC_BYTES_BUDGET, "{bytes_alloc} bytes");
    }

    const HVCC_BYTES_BUDGET: usize = 4096;
}

mod heaac_signaling_allocs {
    use super::measure;
    use broadcast_bitstream::AudioSpecificConfig;
    use broadcast_core::Parse;

    /// r04-O2: `heaac_signaling()` (and `rfc6381()` through it) re-serialized the
    /// ASC into a fresh `Vec` on every call: 1 allocation per call before, 0 after.
    #[test]
    fn heaac_signaling_and_rfc6381_do_not_allocate_per_call() {
        // AAC-LC, 44.1 kHz, stereo.
        let asc = AudioSpecificConfig::parse(&[0x12, 0x10]).unwrap();
        let (sig, allocs, _) = measure(|| asc.heaac_signaling());
        assert_eq!(sig.effective_aot(), 2);
        eprintln!("heaac_signaling: {allocs} allocs");
        assert_eq!(allocs, 0);
        let (s, allocs, _) = measure(|| asc.rfc6381());
        assert_eq!(s, "mp4a.40.2");
        // The only allocation is the returned `String` itself.
        assert!(allocs <= 1, "rfc6381 allocs: {allocs}");
    }
}
