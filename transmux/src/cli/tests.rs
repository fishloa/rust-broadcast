#[cfg(test)]
mod cli_error_display_tests {
    use super::super::CliError;
    use std::error::Error as _;

    #[test]
    fn every_variant_renders_its_text_and_chains_no_source() {
        let cases = [
            (
                CliError::Io(std::io::Error::other("disk gone")),
                "i/o error: disk gone",
            ),
            (
                CliError::Transmux(crate::Error::BoxSizeUnderflow {
                    size: 4,
                    header_size: 8,
                }),
                "transmux error: box size 4 is smaller than header (8 bytes)",
            ),
            (
                CliError::UnknownContainer,
                "unknown input container: leading bytes match no supported format (MPEG-TS, MP4/CMAF, MPEG-PS, WebM, FLV)",
            ),
            (
                CliError::UnsupportedContainer("MXF"),
                "unsupported input container MXF: this CLI demuxes MPEG-TS, MP4/CMAF, MPEG-PS, WebM/Matroska and FLV",
            ),
            (
                CliError::UtcTimingNeedsLl,
                "--utc-timing-url needs --ll (MPD/UTCTiming is emitted only for the low-latency DASH profile)",
            ),
            (
                CliError::UndeterminedFormat,
                "output format not given and not inferable from the output extension; pass -f/--format",
            ),
            (
                CliError::NoTracksSelected,
                "the --tracks selection matched no tracks in the input",
            ),
            (
                CliError::BadKey("k".to_string()),
                "invalid --key (k): expected <32-hex-KID>:<32-hex-key>",
            ),
            (
                CliError::ProgressiveNeedsSeekableOutput,
                "progressive MP4 output must be a seekable file, not standard output",
            ),
            (
                CliError::ManifestToStdout,
                "an HLS/DASH/Smooth manifest needs a file output path; its segments are written beside it",
            ),
            (
                CliError::Flv(crate::flv::FlvError::UnsupportedCodec { codec: "Vorbis" }),
                "flv mux: codec Vorbis has no FLV carriage",
            ),
            (
                CliError::BadDataIdentity("4=ts".to_string()),
                "invalid --data-identity (4=ts): expected <track>=ts:<stream_type>[:<descriptors-hex>] | mp4:<handler>:<sample-entry-hex> | matroska:<codec_id>[:<codec-private-hex>]",
            ),
        ];
        for (error, text) in cases {
            assert_eq!(error.to_string(), text);
            assert!(error.source().is_none(), "{text}");
        }
    }
}

#[cfg(test)]
mod all_variants_tests {
    use super::super::{Container, FormatArg, OutputFormat};
    use clap::ValueEnum;

    #[test]
    fn container_all_lists_every_variant() {
        for container in Container::ALL {
            match container {
                Container::MpegTs
                | Container::Mp4
                | Container::MpegPs
                | Container::WebM
                | Container::Flv => {}
            }
        }
        for probe in [
            Container::MpegTs,
            Container::Mp4,
            Container::MpegPs,
            Container::WebM,
            Container::Flv,
        ] {
            assert!(Container::ALL.contains(&probe), "{probe} missing from ALL");
        }
    }

    #[test]
    fn output_format_all_matches_the_flag_values() {
        let from_flags: Vec<OutputFormat> = FormatArg::value_variants()
            .iter()
            .map(|arg| OutputFormat::from(*arg))
            .collect();
        assert_eq!(from_flags, OutputFormat::ALL);
    }
}

#[cfg(test)]
mod availability_start_time_tests {
    use super::super::availability_start_time;

    #[test]
    fn formats_whole_seconds_utc_with_a_z_suffix() {
        assert_eq!(availability_start_time(0), "1970-01-01T00:00:00Z");
        assert_eq!(availability_start_time(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(
            availability_start_time(1_700_000_000),
            "2023-11-14T22:13:20Z"
        );
        assert_eq!(
            availability_start_time(4_107_542_400),
            "2100-03-01T00:00:00Z"
        );
        assert_eq!(availability_start_time(-1), "1969-12-31T23:59:59Z");
    }

    #[test]
    fn out_of_range_seconds_clamp_to_the_epoch_not_a_panic() {
        assert_eq!(availability_start_time(i64::MAX), "1970-01-01T00:00:00Z");
    }
}

// ---------------------------------------------------------------------------
// Detected container + output format
// ---------------------------------------------------------------------------

#[cfg(test)]
mod data_identity_tests {
    use super::super::{parse_data_identity, parse_data_identity_argument};
    use crate::ir::{DataCarriage, DataIdentity};

    #[test]
    fn every_documented_form_parses() {
        assert_eq!(
            parse_data_identity("ts:6"),
            Some(DataIdentity::Ts {
                stream_type: 6,
                descriptors: Vec::new(),
                carriage: DataCarriage::Pes,
            })
        );
        assert_eq!(
            parse_data_identity("ts:134:0A0B"),
            Some(DataIdentity::Ts {
                stream_type: 134,
                descriptors: vec![0x0A, 0x0B],
                carriage: DataCarriage::Pes,
            })
        );
        assert_eq!(
            parse_data_identity("mp4:meta:0000001467706d64"),
            Some(DataIdentity::Mp4 {
                handler: *b"meta",
                sample_entry: bytes::Bytes::from_static(&[0, 0, 0, 0x14, b'g', b'p', b'm', b'd']),
            })
        );
        assert_eq!(
            parse_data_identity("matroska:S_TEXT/UTF8:4142"),
            Some(DataIdentity::Matroska {
                codec_id: String::from("S_TEXT/UTF8"),
                codec_private: bytes::Bytes::from_static(&[0x41, 0x42]),
            })
        );
    }

    #[test]
    fn malformed_forms_are_none_or_a_typed_error() {
        assert_eq!(parse_data_identity("ts"), None);
        assert_eq!(parse_data_identity("ts:256"), None);
        assert_eq!(parse_data_identity("ts:6:0"), None);
        assert_eq!(parse_data_identity("mp4:met:00"), None);
        assert_eq!(parse_data_identity("mp4:meta:"), None);
        assert_eq!(parse_data_identity("matroska:"), None);
        assert_eq!(parse_data_identity("mkv:x"), None);
        assert!(parse_data_identity_argument("not-a-track=ts:6").is_err());
        assert!(parse_data_identity_argument("4").is_err());
        assert_eq!(
            parse_data_identity_argument("4=ts:6").expect("valid"),
            (
                broadcast_core::ids::TrackId::new(4),
                DataIdentity::Ts {
                    stream_type: 6,
                    descriptors: Vec::new(),
                    carriage: DataCarriage::Pes,
                }
            )
        );
    }
}

#[cfg(all(test, feature = "cenc"))]
mod parse_hex16_tests {
    use super::super::parse_hex16;

    /// 32 BYTES but not 32 hex chars: `"a" + 15 × "é" + "b"`. The old
    /// `&s[i * 2..i * 2 + 2]` slice cuts the first `é` in half and panics.
    #[test]
    fn non_ascii_input_of_the_right_byte_length_is_none_not_a_panic() {
        let s = format!("a{}b", "é".repeat(15));
        assert_eq!(s.len(), 32);
        assert_eq!(parse_hex16(&s), None);
    }

    /// `u8::from_str_radix("+1", 16)` is `Ok(1)`, so the old parser accepted a
    /// sign in place of a hex digit.
    #[test]
    fn a_sign_is_not_a_hex_digit() {
        assert_eq!(parse_hex16(&"+1".repeat(16)), None);
        assert_eq!(parse_hex16(&"-1".repeat(16)), None);
    }

    #[test]
    fn valid_key_still_parses_and_whitespace_is_trimmed() {
        let hex = "0102030405060708090a0b0c0d0e0f10";
        assert_eq!(
            parse_hex16(&format!("  {hex}\n")),
            Some([1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16])
        );
        assert_eq!(parse_hex16("0102"), None);
    }
}

#[cfg(all(test, feature = "cenc"))]
mod key_redaction_tests {
    //! W8/W-CSA-4 adversarial review: `CliError::BadKey` must never carry the
    //! key half of a malformed `--key` argument, through any of the three
    //! ways `parse_key` can reject one.
    use super::super::*;

    const KID_HEX: &str = "0102030405060708090a0b0c0d0e0f10";
    const KEY_HEX: &str = "aabbccddeeff00112233445566778899";

    #[test]
    fn missing_separator_reports_length_only() {
        // No `:` at all — `kid_part` (the whole string) is not 32 hex chars.
        let spec = format!("{KID_HEX}{KEY_HEX}");
        let err = parse_key(&spec).unwrap_err();
        let display = format!("{err}");
        let debug = format!("{err:?}");
        assert!(
            !display.contains(KEY_HEX),
            "Display leaked key hex: {display}"
        );
        assert!(!debug.contains(KEY_HEX), "Debug leaked key hex: {debug}");
        assert!(
            !display.contains(KID_HEX),
            "no separator means no verified KID half either"
        );
    }

    #[test]
    fn malformed_kid_half_reports_length_only() {
        // KID half is present but not valid hex — must not fall back to
        // printing the raw string (which would still carry the key half).
        let spec = format!("not-32-hex-chars:{KEY_HEX}");
        let err = parse_key(&spec).unwrap_err();
        let display = format!("{err}");
        let debug = format!("{err:?}");
        assert!(
            !display.contains(KEY_HEX),
            "Display leaked key hex: {display}"
        );
        assert!(!debug.contains(KEY_HEX), "Debug leaked key hex: {debug}");
    }

    #[test]
    fn malformed_key_half_still_redacts_and_keeps_the_kid() {
        // KID half is valid; only the key half is malformed. The KID is not
        // secret and may appear; the (malformed) key half must not.
        let bad_key_half = "not-32-hex-chars-either";
        let spec = format!("{KID_HEX}:{bad_key_half}");
        let err = parse_key(&spec).unwrap_err();
        let display = format!("{err}");
        let debug = format!("{err:?}");
        assert!(
            !display.contains(bad_key_half),
            "Display leaked the key half: {display}"
        );
        assert!(
            !debug.contains(bad_key_half),
            "Debug leaked the key half: {debug}"
        );
        assert!(
            display.contains(KID_HEX),
            "the KID half is not secret: {display}"
        );
    }

    #[test]
    fn well_formed_key_parses_without_going_through_bad_key() {
        let spec = format!("{KID_HEX}:{KEY_HEX}");
        assert!(parse_key(&spec).is_ok());
    }

    #[test]
    fn unsupported_container_message_has_no_whitespace_run() {
        let msg = format!("{}", CliError::UnsupportedContainer("ogg"));
        assert_eq!(
            msg,
            "unsupported input container ogg: this CLI demuxes MPEG-TS, \
             MP4/CMAF, MPEG-PS, WebM/Matroska and FLV"
        );
    }
}

#[cfg(test)]
mod headend_preset_pins {
    use super::super::*;
    use test_harness::values::nz;

    const MIB: usize = 1 << 20;
    const MIB_U64: u64 = 1 << 20;

    #[test]
    fn the_binary_runs_under_these_headend_values() {
        assert_eq!(
            isobmff_limits(),
            isobmff::Limits::for_profile(broadcast_core::Profile::Headend)
                .with_max_depth(16)
                .with_max_moov_bytes(256 * MIB_U64)
                .with_max_samples_per_track(50_000_000)
                .with_max_sample_bytes(64 << 20)
                .with_max_fragment_bytes(64 * MIB_U64)
                .with_max_metadata_item_bytes(16 * MIB_U64)
                .with_max_items(1 << 24)
                .with_max_properties(1 << 24)
                .with_max_references(1 << 24)
                .with_max_fragment_samples(1 << 30)
                .with_max_item_ranges(1 << 24)
                .with_max_zero_width_trun_samples(1 << 20)
                .with_max_remembered_indexes(16)
                .with_max_carried_box_bytes(16 * MIB_U64)
                .with_max_resync_scan_bytes(1024 * MIB_U64)
                .with_max_mdat_ranges_per_fragment(1 << 16)
                .with_max_top_level_boxes(1 << 20)
        );
        assert_eq!(
            pending_limits(),
            PendingLimits {
                max_samples: nz(7200),
                max_bytes: nz(512 * MIB),
            }
        );
        let timings = ts_hls_timings();
        assert_eq!(
            (timings.max_pcr_fill, timings.catch_up_hold),
            (Duration::from_secs(10), Duration::from_secs(1))
        );
        assert_eq!(
            interleave_limits(),
            InterleaveLimits {
                max_held_samples: nz(1 << 16),
                max_held_bytes: nz(64 * MIB),
                max_lead: Duration::from_secs(900),
            }
        );
        assert_eq!(
            flv_limits(),
            crate::FlvDemuxLimits::for_profile(broadcast_core::Profile::Headend)
                .with_amf0(
                    rtmp_runtime::amf0::Amf0Limits::for_profile(broadcast_core::Profile::Headend)
                        .with_max_depth(32)
                        .with_max_values(4096)
                )
                .with_max_resync_bytes(nz(MIB))
        );
        assert_eq!(
            ts_demux_limits(),
            TsDemuxLimits::for_profile(broadcast_core::Profile::Headend)
                .with_max_pes_unit_bytes(nz(64 * MIB))
                .with_max_probe_backlog_bytes(64 * MIB)
                .with_max_probe_backlog_total_bytes(64 * MIB)
                .with_max_unattributed_bytes(64 * MIB)
                .with_max_degraded_events(1 << 20)
                .with_max_programs(512)
                .with_max_es_pids(2048)
                .with_max_pes_total_bytes(64 * MIB)
                .with_damaged_units(crate::UnitLossPolicy::Drop)
                .with_damaged_units(UnitLossPolicy::DeliverFlagged)
        );
        assert_eq!(
            ps_demux_limits(),
            PsDemuxLimits::for_profile(broadcast_core::Profile::Headend)
                .with_max_probe_bytes(MIB)
                .with_max_held_samples(4096)
                .with_max_held_bytes(256 * MIB)
                .with_max_total_held_bytes(512 * MIB)
                .with_max_streams(256)
                .with_max_unit_bytes(64 * MIB)
                .with_fallback_frame_duration(3600)
                .with_scanner(
                    mpeg_ps::PsLimits::for_profile(broadcast_core::Profile::Headend)
                        .with_max_pes_bytes(mpeg_ps::MAX_PES_BYTES)
                )
        );
    }
}

#[cfg(test)]
mod seekable_discovery_tests {
    use super::super::*;
    use std::cell::RefCell;
    use std::io::Cursor;
    use std::rc::Rc;

    #[derive(Default)]
    struct Calls {
        reads: usize,
        seeks: usize,
        bytes: u64,
    }

    struct Counting {
        inner: Cursor<Vec<u8>>,
        calls: Rc<RefCell<Calls>>,
    }

    fn counting(bytes: Vec<u8>) -> (Counting, Rc<RefCell<Calls>>) {
        let calls = Rc::new(RefCell::new(Calls::default()));
        (
            Counting {
                inner: Cursor::new(bytes),
                calls: Rc::clone(&calls),
            },
            calls,
        )
    }

    impl Read for Counting {
        fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
            let read = self.inner.read(out)?;
            let mut calls = self.calls.borrow_mut();
            calls.reads += 1;
            calls.bytes += read as u64;
            Ok(read)
        }
    }

    impl Seek for Counting {
        fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
            self.calls.borrow_mut().seeks += 1;
            self.inner.seek(to)
        }
    }

    struct Sink {
        bytes: Vec<u8>,
    }

    impl Emit for Sink {
        fn append(&mut self, bytes: &[u8]) -> CliResult<()> {
            self.bytes.extend_from_slice(bytes);
            Ok(())
        }
        fn patch(&mut self, offset: u64, bytes: &[u8]) -> CliResult<()> {
            let at = usize::try_from(offset).expect("offset");
            if self.bytes.len() < at + bytes.len() {
                self.bytes.resize(at + bytes.len(), 0);
            }
            self.bytes[at..at + bytes.len()].copy_from_slice(bytes);
            Ok(())
        }
        fn side(&mut self, _: &str, bytes: &[u8]) -> CliResult<()> {
            self.bytes.extend_from_slice(bytes);
            Ok(())
        }
        fn rename_side(&mut self, _: &str, _: &str) -> CliResult<()> {
            Ok(())
        }
        fn text(&mut self, text: &str) -> CliResult<()> {
            self.bytes.extend_from_slice(text.as_bytes());
            Ok(())
        }
        fn seekable(&self) -> bool {
            true
        }
    }

    type Facts = (String, String, String);

    fn facts(specs: Vec<TrackSpec>, movie: Timescale, starts: &TrackStarts) -> Facts {
        (
            format!("{specs:?}"),
            format!("{movie:?}"),
            format!("{starts:?}"),
        )
    }

    fn whole_pass(bytes: &[u8], container: Container, opts: &Opts) -> (Facts, u64) {
        let (mut reader, calls) = counting(bytes.to_vec());
        let mut collector = SpecCollector::default();
        drive_seekable(
            &mut reader,
            container,
            Some(bytes.len() as u64),
            opts.damaged_units,
            &mut |event, movie| {
                collector.movie(movie);
                collector.event(&event);
                Ok(())
            },
        )
        .expect("whole pass");
        let specs = apply_specs(collector.specs.clone(), opts, opts.format).expect("specs");
        let movie = movie_timescale(container, collector.movie);
        let read = calls.borrow().bytes;
        (facts(specs, movie, &collector.starts), read)
    }

    fn discovery(bytes: &[u8], container: Container, opts: &Opts) -> (Facts, u64) {
        let (mut reader, calls) = counting(bytes.to_vec());
        let (specs, movie, starts) =
            discover_seekable(&mut reader, container, Some(bytes.len() as u64), opts)
                .expect("discovery");
        let read = calls.borrow().bytes;
        (facts(specs, movie, &starts), read)
    }

    fn fragments_of(bytes: &[u8]) -> (Vec<u8>, Vec<(u32, Vec<u8>)>) {
        let mut head = Vec::new();
        let mut pairs: Vec<(u32, Vec<u8>)> = Vec::new();
        let mut moof: Option<(u32, Vec<u8>)> = None;
        for item in isobmff::BoxIter::new(bytes).filter_map(Result::ok) {
            match item.four_cc() {
                kind if kind == *b"moof" => {
                    let tfhd = &item.bytes[32..];
                    assert_eq!(&tfhd[4..8], b"tfhd", "one traf per fragment");
                    let id = u32::from_be_bytes(tfhd[12..16].try_into().expect("id"));
                    moof = Some((id, item.bytes.to_vec()));
                }
                kind if kind == *b"mdat" => {
                    let (id, mut pair) = moof.take().expect("moof before mdat");
                    pair.extend_from_slice(item.bytes);
                    pairs.push((id, pair));
                }
                kind if kind == *b"ftyp" || kind == *b"moov" => head.extend_from_slice(item.bytes),
                _ => {}
            }
        }
        (head, pairs)
    }

    const FRAGMENT_FIXTURE: &str = "mp4/cmaf/av-frag.mp4";
    const REPEATS: usize = 60;

    #[test]
    fn a_fragmented_file_is_discovered_from_its_first_fragments() {
        let (head, pairs) = fragments_of(&test_fixtures::read(FRAGMENT_FIXTURE));
        let mut image = head;
        for _ in 0..REPEATS {
            for (_, pair) in &pairs {
                image.extend_from_slice(pair);
            }
        }
        let opts = Opts::default();
        let (whole, whole_read) = whole_pass(&image, Container::Mp4, &opts);
        let (early, early_read) = discovery(&image, Container::Mp4, &opts);
        assert_eq!(early, whole);
        assert!(whole_read >= image.len() as u64);
        assert!(
            early_read * REPEATS as u64 <= whole_read,
            "{early_read} bytes read of {whole_read}"
        );
    }

    #[test]
    fn tracks_in_separate_runs_of_fragments_are_discovered_as_a_whole_pass_does() {
        let (head, pairs) = fragments_of(&test_fixtures::read(FRAGMENT_FIXTURE));
        let first = pairs[0].0;
        let mut image = head;
        for (_, pair) in pairs.iter().filter(|(id, _)| *id == first) {
            image.extend_from_slice(pair);
        }
        for (_, pair) in pairs.iter().filter(|(id, _)| *id != first) {
            image.extend_from_slice(pair);
        }
        let opts = Opts::default();
        let (whole, _) = whole_pass(&image, Container::Mp4, &opts);
        let (early, _) = discovery(&image, Container::Mp4, &opts);
        assert_eq!(early, whole);
        assert_eq!(
            early.2.matches("(2,").count(),
            1,
            "second track has a start"
        );
    }

    #[test]
    fn every_mp4_and_matroska_fixture_discovers_what_a_whole_pass_does() {
        let opts = Opts::default();
        let mut compared = 0;
        let mut ended_early = 0;
        for rel in [
            "mp4/cmaf/av-frag.mp4",
            "mp4/frag/h264-high.frag.mp4",
            "mp4/frag/opus.frag.mp4",
            "mkv/h264-aac.mkv",
            "mkv/vp9-opus.webm",
            "mkv/av1-opus.webm",
            "mkv/ac3.mkv",
        ] {
            let bytes = test_fixtures::read(rel);
            let container = detect_container(&bytes).expect("container");
            let (whole, whole_read) = whole_pass(&bytes, container, &opts);
            let (early, early_read) = discovery(&bytes, container, &opts);
            assert_eq!(early, whole, "{rel}");
            assert!(early_read <= whole_read, "{rel}");
            ended_early += usize::from(early_read < whole_read);
            compared += 1;
        }
        assert_eq!(compared, 7);
        assert!(ended_early >= 1, "no fixture ended early");
    }

    #[test]
    fn a_transport_stream_whose_track_changes_is_read_to_the_end() {
        let bytes = test_fixtures::read("ts/h264-two-resolutions.ts");
        let opts = Opts::default();
        let (whole, whole_read) = whole_pass(&bytes, Container::MpegTs, &opts);
        let (found, found_read) = discovery(&bytes, Container::MpegTs, &opts);
        assert_eq!(found, whole);
        assert_eq!(found_read, whole_read);
        assert_eq!(found_read, bytes.len() as u64);
    }

    #[test]
    fn a_window_over_the_file_cuts_its_reads_and_seeks_and_keeps_the_output() {
        let bytes = test_fixtures::read(FRAGMENT_FIXTURE);
        let opts = Opts::default();
        let run = |windowed: bool| {
            let (reader, calls) = counting(bytes.clone());
            let mut sink = Sink { bytes: Vec::new() };
            let len = Some(bytes.len() as u64);
            if windowed {
                let window = core::num::NonZeroUsize::new(READ_CHUNK_BYTES).expect("window");
                let mut file = isobmff::driver::WindowReader::new(reader, window);
                run_seekable(&mut file, Container::Mp4, len, &opts, &mut sink).expect("run");
            } else {
                let mut file = reader;
                run_seekable(&mut file, Container::Mp4, len, &opts, &mut sink).expect("run");
            }
            let calls = calls.borrow();
            (sink.bytes, calls.reads + calls.seeks)
        };
        let (plain_out, plain_calls) = run(false);
        let (window_out, window_calls) = run(true);
        assert_eq!(window_out, plain_out);
        assert!(
            window_calls * 4 <= plain_calls,
            "{window_calls} calls windowed, {plain_calls} bare"
        );
    }
}
