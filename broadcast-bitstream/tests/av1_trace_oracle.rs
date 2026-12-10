//! Oracle test: FFmpeg's `trace_headers` bitstream filter against the AV1
//! facts this crate reads. Every expected value comes from the trace, which
//! prints each syntax element with its bit offset in the OBU, the frame size
//! and tile grid it derived, and the tile-group header fields; nothing is
//! computed by this crate's own code. Every frame of every vector in
//! `private/fixtures/video/av1/` is compared: the IVF files, the Matroska file
//! (re-wrapped by FFmpeg as a low-overhead `.obu` stream, which is what is
//! traced) and the two Annex B files. Skips loudly when ffmpeg is not on PATH,
//! and fails instead under `REQUIRE_FFMPEG_ORACLE=1` or
//! `REQUIRE_EXTERNAL_TOOLS=1` (the CI `oracles` job).

use std::collections::BTreeMap;
use std::process::Command;
use std::time::Duration;

use broadcast_bitstream::av1::{
    Av1Limits, DecoderState, FrameHeader, Obu, ObuType, SequenceHeader, TileGroupLayout,
    classify_temporal_units, walk_annex_b, walk_low_overhead,
};

/// Set (or `REQUIRE_EXTERNAL_TOOLS`) to fail instead of skipping without
/// ffmpeg; `tools/run-oracles.sh`, the CI `oracles` job, sets it.
const REQUIRE_ENV: &str = "REQUIRE_FFMPEG_ORACLE";

fn limits() -> Av1Limits {
    Av1Limits::for_profile(broadcast_core::Profile::Headend)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Section {
    Header,
    Sequence,
    Frame,
    TileGroup,
    Other,
}

#[derive(Debug)]
struct Entry {
    bit: usize,
    width: usize,
    name: String,
    value: i64,
    section: Section,
}

#[derive(Debug, Default)]
struct FrameLine {
    width: u32,
    height: u32,
    upscaled: u32,
    render_width: u32,
    render_height: u32,
    tile_cols: u32,
    tile_rows: u32,
}

#[derive(Debug, Default)]
struct ObuTrace {
    entries: Vec<Entry>,
    frame_line: Option<FrameLine>,
}

impl ObuTrace {
    fn in_section(&self, section: Section) -> impl Iterator<Item = &Entry> {
        self.entries.iter().filter(move |e| e.section == section)
    }

    fn fields(&self, section: Section) -> BTreeMap<&str, i64> {
        let mut map = BTreeMap::new();
        for entry in self.in_section(section) {
            map.entry(entry.name.as_str()).or_insert(entry.value);
        }
        map
    }

    fn has(&self, section: Section) -> bool {
        self.in_section(section).next().is_some()
    }
}

fn parse_frame_line(line: &str) -> FrameLine {
    let words: Vec<&str> = line.split_whitespace().collect();
    let after = |key: &str| {
        let at = words.iter().position(|w| *w == key).expect(key);
        words[at + 1].trim_end_matches('.')
    };
    let pair = |text: &str| {
        let (a, b) = text.split_once('x').expect("WxH");
        (a.parse().unwrap(), b.parse().unwrap())
    };
    let (width, height) = pair(after("size"));
    let (render_width, render_height) = pair(after("render"));
    // FFmpeg prints `tiles <TileRows>x<TileCols>` (checked against the
    // tile_cols_log2 it traces for the three-column svc vectors).
    let (tile_rows, tile_cols) = pair(after("tiles"));
    FrameLine {
        width,
        height,
        upscaled: after("upscaled").parse().unwrap(),
        render_width,
        render_height,
        tile_cols,
        tile_rows,
    }
}

struct Trace {
    obus: Vec<ObuTrace>,
    key_packets: Vec<bool>,
}

fn parse_trace(stderr: &str) -> Trace {
    let mut obus: Vec<ObuTrace> = Vec::new();
    let mut key_packets = Vec::new();
    let mut in_packets = false;
    let mut section = Section::Other;
    for line in stderr.lines() {
        let Some(rest) = line
            .strip_prefix("[trace_headers @ ")
            .and_then(|tail| tail.split_once("] "))
            .map(|(_, rest)| rest)
        else {
            continue;
        };
        if rest.starts_with("Packet:") {
            in_packets = true;
            key_packets.push(rest.contains(", key frame,"));
            continue;
        }
        if !in_packets {
            continue;
        }
        if rest.starts_with("OBU header") {
            obus.push(ObuTrace::default());
            section = Section::Header;
            continue;
        }
        let Some(current) = obus.last_mut() else {
            continue;
        };
        if rest.starts_with("Sequence Header") {
            section = Section::Sequence;
            continue;
        }
        if rest.starts_with("Frame Header") {
            section = Section::Frame;
            continue;
        }
        if rest.starts_with("Tile Group") {
            section = Section::TileGroup;
            continue;
        }
        if rest.starts_with("Frame ") && rest.contains(" size ") {
            current.frame_line = Some(parse_frame_line(rest));
            continue;
        }
        let words: Vec<&str> = rest.split_whitespace().collect();
        let Some(bit) = words.first().and_then(|w| w.parse::<usize>().ok()) else {
            section = Section::Other;
            continue;
        };
        let Some(name) = words.get(1) else { continue };
        let Some(value) = words.last().and_then(|w| w.parse::<i64>().ok()) else {
            continue;
        };
        let width = if words.len() >= 5 { words[2].len() } else { 0 };
        let mut entry_section = section;
        if name.starts_with("trailing_") || *name == "zero_bit" {
            entry_section = Section::Other;
            if section == Section::Frame {
                section = Section::Other;
            }
        }
        current.entries.push(Entry {
            bit,
            width,
            name: name.to_string(),
            value,
            section: entry_section,
        });
    }
    Trace { obus, key_packets }
}

fn trace(path: &str) -> Option<Trace> {
    if !test_fixtures::process::require_tool("ffmpeg", "-version", REQUIRE_ENV) {
        return None;
    }
    let mut command = Command::new(test_fixtures::process::tool("ffmpeg"));
    command.args([
        "-v",
        "trace",
        "-i",
        path,
        "-c",
        "copy",
        "-bsf:v",
        "trace_headers",
        "-f",
        "null",
        "-",
    ]);
    let output = test_fixtures::process::output_bounded(&mut command, Duration::from_secs(120))
        .unwrap_or_else(|error| panic!("ffmpeg trace failed: {error}"));
    assert!(output.status.success(), "ffmpeg trace of {path} failed");
    Some(parse_trace(&String::from_utf8_lossy(&output.stderr)))
}

fn ivf_payload(bytes: &[u8]) -> Vec<u8> {
    assert_eq!(&bytes[..4], b"DKIF");
    let mut at = 32usize;
    let mut out = Vec::new();
    while at + 12 <= bytes.len() {
        let len = u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
        out.extend_from_slice(&bytes[at + 12..at + 12 + len]);
        at += 12 + len;
    }
    out
}

fn opt_bool(value: Option<bool>) -> Option<i64> {
    value.map(i64::from)
}

/// The frame-header facts by their FFmpeg trace names.
fn frame_fields(header: &FrameHeader) -> Vec<(String, Option<i64>)> {
    let mut out: Vec<(String, Option<i64>)> = vec![
        (
            "show_existing_frame".into(),
            Some(i64::from(header.show_existing_frame())),
        ),
        (
            "frame_to_show_map_idx".into(),
            header.frame_to_show_map_idx().map(i64::from),
        ),
        ("show_frame".into(), Some(i64::from(header.show_frame()))),
        ("showable_frame".into(), opt_bool(header.showable_frame())),
        (
            "error_resilient_mode".into(),
            opt_bool(header.error_resilient_mode()),
        ),
        (
            "disable_cdf_update".into(),
            opt_bool(header.disable_cdf_update()),
        ),
        (
            "allow_screen_content_tools".into(),
            opt_bool(header.allow_screen_content_tools()),
        ),
        (
            "current_frame_id".into(),
            header.current_frame_id().map(i64::from),
        ),
        (
            "frame_size_override_flag".into(),
            opt_bool(header.frame_size_override_flag()),
        ),
        ("order_hint".into(), header.order_hint().map(i64::from)),
        (
            "primary_ref_frame".into(),
            header.primary_ref_frame().map(i64::from),
        ),
        (
            "refresh_frame_flags".into(),
            header.refresh_frame_flags().map(i64::from),
        ),
        ("allow_intrabc".into(), opt_bool(header.allow_intrabc())),
        (
            "allow_high_precision_mv".into(),
            opt_bool(header.allow_high_precision_mv()),
        ),
        (
            "use_ref_frame_mvs".into(),
            opt_bool(header.use_ref_frame_mvs()),
        ),
        (
            "disable_frame_end_update_cdf".into(),
            opt_bool(header.disable_frame_end_update_cdf()),
        ),
        ("base_q_idx".into(), header.base_q_idx().map(i64::from)),
        (
            "segmentation_enabled".into(),
            opt_bool(header.segmentation_enabled()),
        ),
        ("delta_q_present".into(), opt_bool(header.delta_q_present())),
        (
            "delta_lf_present".into(),
            opt_bool(header.delta_lf_present()),
        ),
        (
            "reference_select".into(),
            opt_bool(header.reference_select()),
        ),
        (
            "skip_mode_present".into(),
            opt_bool(header.skip_mode_present()),
        ),
        (
            "allow_warped_motion".into(),
            opt_bool(header.allow_warped_motion()),
        ),
        ("reduced_tx_set".into(), opt_bool(header.reduced_tx_set())),
        ("apply_grain".into(), opt_bool(header.apply_grain())),
    ];
    if let Some(frame_type) = header.frame_type()
        && !header.show_existing_frame()
    {
        out.push(("frame_type".into(), Some(i64::from(frame_type.code()))));
    }
    if let Some(frame_type) = header.frame_type()
        && frame_type.code() % 2 == 1
    {
        // An intra frame codes force_integer_mv and then infers 1 (5.9.2).
        out.push((
            "force_integer_mv".into(),
            opt_bool(header.force_integer_mv()),
        ));
    }
    if let Some(refs) = header.ref_frame_idx() {
        for (index, value) in refs.iter().enumerate() {
            out.push((format!("ref_frame_idx[{index}]"), Some(i64::from(*value))));
        }
    }
    if let Some(size) = header.frame_size() {
        out.push((
            "frame_width_minus_1".into(),
            Some(i64::from(size.upscaled_width()) - 1),
        ));
        out.push((
            "frame_height_minus_1".into(),
            Some(i64::from(size.frame_height()) - 1),
        ));
        if size.render_width() != size.upscaled_width()
            || size.render_height() != size.frame_height()
        {
            out.push((
                "render_width_minus_1".into(),
                Some(i64::from(size.render_width()) - 1),
            ));
            out.push((
                "render_height_minus_1".into(),
                Some(i64::from(size.render_height()) - 1),
            ));
        }
    }
    if let Some(tiles) = header.tile_info() {
        out.push((
            "uniform_tile_spacing_flag".into(),
            Some(i64::from(tiles.uniform_tile_spacing())),
        ));
        out.push((
            "context_update_tile_id".into(),
            Some(i64::from(tiles.context_update_tile_id())),
        ));
        if tiles.uniform_tile_spacing() {
            out.push(("tile_cols_log2".into(), Some(i64::from(tiles.cols_log2()))));
            out.push(("tile_rows_log2".into(), Some(i64::from(tiles.rows_log2()))));
        }
        if let Some(bytes) = tiles.tile_size_bytes() {
            out.push(("tile_size_bytes_minus1".into(), Some(i64::from(bytes) - 1)));
        }
    }
    out
}

/// FFmpeg traces the raw `decode_subexp` value of each `gm_params` entry; this
/// is the §5.9.25-5.9.29 arithmetic that turns it into `gm_params` when
/// `PrevGmParams` holds the `setup_past_independence` defaults
/// (`primary_ref_frame == PRIMARY_REF_NONE`).
fn gm_param_from_trace(v: i64, idx: usize, translation: bool, high_precision: bool) -> i64 {
    let (abs_bits, prec_bits) = match (idx < 2, translation) {
        (true, true) => (
            9 - i64::from(!high_precision),
            3 - i64::from(!high_precision),
        ),
        (true, false) => (12, 6),
        (false, _) => (12, 15),
    };
    let prec_diff = 16 - prec_bits;
    let diagonal = idx % 3 == 2;
    let round = if diagonal { 1i64 << 16 } else { 0 };
    let sub = if diagonal { 1i64 << prec_bits } else { 0 };
    let previous = if diagonal { 1i64 << 16 } else { 0 };
    let r = (previous >> prec_diff) - sub;
    let mx = 1i64 << abs_bits;
    let (low, high) = (-mx, mx + 1);
    let (range, r) = (high - low, r - low);
    let recenter = |r: i64, v: i64| {
        if v > 2 * r {
            v
        } else if v & 1 == 1 {
            r - ((v + 1) >> 1)
        } else {
            r + (v >> 1)
        }
    };
    let x = if (r << 1) <= range {
        recenter(r, v)
    } else {
        range - 1 - recenter(range - 1 - r, v)
    };
    ((x + low) << prec_diff) + round
}

#[derive(Default)]
struct Tally {
    frames: usize,
    fields: usize,
    tile_groups: usize,
}

fn compare(
    name: &str,
    obus: &[Obu<'_>],
    stream: &[u8],
    trace: &Trace,
    annex_b: bool,
    tally: &mut Tally,
) {
    let oracle = &trace.obus;
    assert_eq!(
        obus.len(),
        oracle.len(),
        "{name}: OBU count (code vs trace)"
    );
    let mut sequence: Option<SequenceHeader> = None;
    let mut state = DecoderState::new();
    let mut current: Option<FrameHeader> = None;
    for (index, (obu, expected)) in obus.iter().zip(oracle).enumerate() {
        let at = format!("{name} OBU {index}");
        let header_fields = expected.fields(Section::Header);
        assert_eq!(
            i64::from(obu.header().obu_type().code()),
            header_fields["obu_type"],
            "{at} obu_type"
        );
        if let Some(size) = header_fields.get("obu_size") {
            assert_eq!(obu.payload().len() as i64, *size, "{at} obu_size");
        }
        assert_eq!(
            obu.header().extension().is_some(),
            header_fields["obu_extension_flag"] == 1,
            "{at} extension flag"
        );
        if let Some(extension) = obu.header().extension() {
            assert_eq!(
                i64::from(extension.temporal_id()),
                header_fields["temporal_id"],
                "{at}"
            );
            assert_eq!(
                i64::from(extension.spatial_id()),
                header_fields["spatial_id"],
                "{at}"
            );
        }
        assert_eq!(
            &stream[obu.payload_offset()..obu.payload_offset() + obu.payload().len()],
            obu.payload(),
            "{at} payload offset"
        );
        let payload_start_bit = expected
            .in_section(Section::Header)
            .map(|e| e.bit + e.width)
            .max()
            .expect("OBU header fields");
        if !annex_b {
            assert_eq!(
                payload_start_bit,
                (obu.payload_offset() - obu.offset()) * 8,
                "{at} payload offset vs traced header length"
            );
        }
        if expected.has(Section::Sequence) {
            let seq = SequenceHeader::parse(obu.payload(), &limits())
                .unwrap_or_else(|e| panic!("{at} sequence header: {e:?}"));
            let f = expected.fields(Section::Sequence);
            let checks: Vec<(&str, i64)> = vec![
                ("seq_profile", i64::from(seq.seq_profile())),
                ("still_picture", i64::from(seq.still_picture())),
                (
                    "reduced_still_picture_header",
                    i64::from(seq.reduced_still_picture_header()),
                ),
                (
                    "max_frame_width_minus_1",
                    i64::from(seq.max_frame_width()) - 1,
                ),
                (
                    "max_frame_height_minus_1",
                    i64::from(seq.max_frame_height()) - 1,
                ),
                (
                    "frame_width_bits_minus_1",
                    i64::from(seq.frame_width_bits()) - 1,
                ),
                (
                    "frame_height_bits_minus_1",
                    i64::from(seq.frame_height_bits()) - 1,
                ),
                (
                    "frame_id_numbers_present_flag",
                    i64::from(seq.frame_id_numbers_present()),
                ),
                (
                    "use_128x128_superblock",
                    i64::from(seq.use_128x128_superblock()),
                ),
                ("enable_order_hint", i64::from(seq.order_hint_bits() > 0)),
                (
                    "enable_ref_frame_mvs",
                    i64::from(seq.enable_ref_frame_mvs()),
                ),
                (
                    "enable_warped_motion",
                    i64::from(seq.enable_warped_motion()),
                ),
                ("enable_superres", i64::from(seq.enable_superres())),
                ("enable_cdef", i64::from(seq.enable_cdef())),
                ("enable_restoration", i64::from(seq.enable_restoration())),
                ("mono_chrome", i64::from(seq.color_config().mono_chrome())),
                ("color_range", i64::from(seq.color_config().color_range())),
                (
                    "separate_uv_delta_q",
                    i64::from(seq.color_config().separate_uv_delta_q()),
                ),
                (
                    "film_grain_params_present",
                    i64::from(seq.film_grain_params_present()),
                ),
                (
                    "operating_points_cnt_minus_1",
                    seq.operating_points().len() as i64 - 1,
                ),
                (
                    "timing_info_present_flag",
                    i64::from(seq.timing_info().is_some()),
                ),
            ];
            for (field, value) in checks {
                if let Some(oracle) = f.get(field) {
                    assert_eq!(value, *oracle, "{at} {field}");
                    tally.fields += 1;
                }
            }
            if let Some(bits) = f.get("order_hint_bits_minus_1") {
                assert_eq!(
                    i64::from(seq.order_hint_bits()) - 1,
                    *bits,
                    "{at} order hint bits"
                );
            }
            if f.get("seq_choose_screen_content_tools") == Some(&1) {
                assert_eq!(
                    seq.force_screen_content_tools(),
                    2,
                    "{at} SELECT_SCREEN_CONTENT_TOOLS"
                );
            }
            if f.get("seq_choose_integer_mv") == Some(&1) {
                assert_eq!(seq.force_integer_mv(), 2, "{at} SELECT_INTEGER_MV");
            }
            for (op, point) in seq.operating_points().iter().enumerate() {
                if let Some(idc) = f.get(format!("operating_point_idc[{op}]").as_str()) {
                    assert_eq!(i64::from(point.idc()), *idc, "{at} idc {op}");
                }
                if let Some(level) = f.get(format!("seq_level_idx[{op}]").as_str()) {
                    assert_eq!(i64::from(point.level_idx()), *level, "{at} level {op}");
                }
            }
            let high = f["high_bitdepth"];
            let depth = match (seq.seq_profile(), high, f.get("twelve_bit")) {
                (2, 1, Some(1)) => 12,
                (_, 1, _) => 10,
                _ => 8,
            };
            assert_eq!(
                i64::from(seq.color_config().bit_depth()),
                depth,
                "{at} bit depth"
            );
            sequence = Some(seq);
        }
        if expected.has(Section::Frame) {
            let seq = sequence
                .as_ref()
                .expect("a sequence header precedes the frame");
            let header = FrameHeader::parse(obu, seq, &limits(), &mut state)
                .unwrap_or_else(|e| panic!("{at} frame header: {e:?}"));
            tally.frames += 1;
            let f = expected.fields(Section::Frame);
            for (field, value) in frame_fields(&header) {
                if let Some(oracle) = f.get(field.as_str()) {
                    assert_eq!(value, Some(*oracle), "{at} {field}");
                    tally.fields += 1;
                }
            }
            if header.primary_ref_frame() == Some(7) {
                for (key, v) in &f {
                    let Some(rest) = key.strip_prefix("gm_params[") else {
                        continue;
                    };
                    let (reference, idx) = rest.trim_end_matches(']').split_once("][").unwrap();
                    let (reference, idx): (usize, usize) =
                        (reference.parse().unwrap(), idx.parse().unwrap());
                    let translation = f[format!("is_rot_zoom[{reference}]").as_str()] == 0
                        && f.get(format!("is_translation[{reference}]").as_str()) == Some(&1);
                    let expected = gm_param_from_trace(
                        *v,
                        idx,
                        translation,
                        header.allow_high_precision_mv().unwrap(),
                    );
                    let params = header.gm_params()[reference - 1].expect("gm params known");
                    assert_eq!(i64::from(params[idx]), expected, "{at} {key}");
                    tally.fields += 1;
                }
            }
            if let Some(line) = &expected.frame_line {
                let size = header.frame_size().expect("frame size known");
                assert_eq!(
                    (
                        size.frame_width(),
                        size.frame_height(),
                        size.upscaled_width()
                    ),
                    (line.width, line.height, line.upscaled),
                    "{at} frame size"
                );
                assert_eq!(
                    (size.render_width(), size.render_height()),
                    (line.render_width, line.render_height),
                    "{at} render size"
                );
                let tiles = header.tile_info().expect("tile info known");
                assert_eq!(
                    (tiles.columns(), tiles.rows()),
                    (line.tile_cols, line.tile_rows),
                    "{at} tile grid"
                );
                tally.fields += 3;
            }
            let end = expected
                .in_section(Section::Frame)
                .map(|e| e.bit + e.width)
                .max()
                .expect("frame header fields");
            if header.header_bits() != Some(end - payload_start_bit) {
                for entry in &expected.entries {
                    eprintln!("{entry:?}");
                }
            }
            assert_eq!(
                header.header_bits(),
                Some(end - payload_start_bit),
                "{at} frame header end bit"
            );
            tally.fields += 1;
            if !header.show_existing_frame() {
                current = Some(header);
            }
        }
        if matches!(obu.header().obu_type(), ObuType::Frame | ObuType::TileGroup) {
            let frame = current
                .as_ref()
                .expect("a frame header precedes the tile group");
            let layout = if obu.header().obu_type() == ObuType::Frame {
                TileGroupLayout::parse_frame(obu.payload(), frame, &limits())
            } else {
                TileGroupLayout::parse(obu.payload(), &frame.tile_info().unwrap(), &limits())
            }
            .unwrap_or_else(|e| panic!("{at} tile group: {e:?}"));
            let f = expected.fields(Section::TileGroup);
            assert_eq!(
                i64::from(layout.tile_start_and_end_present()),
                f.get("tile_start_and_end_present_flag")
                    .copied()
                    .unwrap_or(0),
                "{at} tile_start_and_end_present_flag"
            );
            if let Some(start) = f.get("tg_start") {
                assert_eq!(i64::from(layout.tg_start()), *start, "{at} tg_start");
                assert_eq!(i64::from(layout.tg_end()), f["tg_end"], "{at} tg_end");
            }
            let tiles = layout.tiles();
            assert_eq!(
                tiles.len() as u32,
                layout.tg_end() - layout.tg_start() + 1,
                "{at}"
            );
            let last = tiles.last().unwrap();
            assert_eq!(
                last.offset() + last.len(),
                obu.payload().len(),
                "{at} tiles fill"
            );
            let header_end = match expected.in_section(Section::TileGroup).last() {
                Some(entry) => (entry.bit + entry.width - payload_start_bit).div_ceil(8),
                None if obu.header().obu_type() == ObuType::Frame => frame.header_bytes().unwrap(),
                None => 0,
            };
            assert_eq!(
                layout.header_end(),
                header_end,
                "{at} tile group header end"
            );
            tally.tile_groups += 1;
        }
    }
    let units = classify_temporal_units(obus, &limits(), &mut Default::default())
        .expect("temporal units classify");
    let traced_show_existing = oracle
        .iter()
        .filter(|obu| obu.fields(Section::Frame).get("show_existing_frame") == Some(&1))
        .count();
    let classified_show_existing = units
        .iter()
        .filter(|unit| unit.show_existing_frame())
        .count();
    assert_eq!(
        classified_show_existing, traced_show_existing,
        "{name}: temporal units with show_existing_frame vs traced headers"
    );
    tally.fields += 1;
    assert_eq!(
        units.len(),
        trace.key_packets.len(),
        "{name}: temporal units vs packets"
    );
    for (index, (unit, key)) in units.iter().zip(&trace.key_packets).enumerate() {
        assert_eq!(
            unit.is_random_access_point(),
            *key,
            "{name} temporal unit {index}: random access point vs FFmpeg key-frame flag"
        );
        tally.fields += 1;
    }
}

fn run(name: &str, trace_path: &str, stream: &[u8], annex_b: bool, tally: &mut Tally) -> bool {
    let Some(oracle) = trace(trace_path) else {
        return false;
    };
    let mut findings = Default::default();
    let obus = if annex_b {
        walk_annex_b(stream, &limits(), &mut findings)
    } else {
        walk_low_overhead(stream, &limits(), &mut findings)
    };
    assert!(findings.is_empty(), "{name}: walk findings");
    let before = tally.frames;
    compare(name, &obus, stream, &oracle, annex_b, tally);
    assert!(tally.frames > before, "{name}: no frame compared");
    eprintln!("{name}: {} frames compared", tally.frames - before);
    true
}

#[test]
fn ffmpeg_trace_headers_matches_av1_facts() {
    let mut tally = Tally::default();
    for name in [
        "video/av1/av1-1-b8-01-size-16x16.ivf",
        "video/av1/av1-1-b8-01-size-66x66.ivf",
        "video/av1/av1-1-b10-00-quantizer-00.ivf",
        "video/av1/av1-1-b8-05-mv.ivf",
        "video/av1/av1-1-b8-16-intra_only-intrabc-extreme-dv.ivf",
        "video/av1/av1-1-b8-22-svc-L1T2.ivf",
        "video/av1/av1-1-b8-22-svc-L2T2.ivf",
        "video/av1/av1-1-b8-23-film_grain-50.ivf",
        "video/av1/av1-1-b8-24-monochrome.ivf",
    ] {
        let Some(path) = test_fixtures::require(name, "av1_trace_oracle") else {
            return;
        };
        let payload = ivf_payload(&std::fs::read(&path).expect("read IVF"));
        if !run(name, &path.to_string_lossy(), &payload, false, &mut tally) {
            return;
        }
    }
    for name in [
        "video/av1/av1-1-b8-22-svc-L1T2.annexb",
        "video/av1/av1-1-b8-23-film_grain-50.annexb",
    ] {
        let Some(path) = test_fixtures::require(name, "av1_trace_oracle") else {
            return;
        };
        let stream = std::fs::read(&path).expect("read Annex B");
        run(name, &path.to_string_lossy(), &stream, true, &mut tally);
    }
    let Some(mkv) = test_fixtures::require("video/av1/av1-1-b8-03-sizeup.mkv", "av1_trace_oracle")
    else {
        return;
    };
    let scratch = test_fixtures::process::scratch_dir("av1-trace-oracle");
    let obu_path = scratch.path().join("sizeup.obu");
    let mut command = Command::new(test_fixtures::process::tool("ffmpeg"));
    command.arg("-v").arg("error").arg("-y").arg("-i").arg(&mkv);
    command.args(["-c", "copy", "-f", "obu"]).arg(&obu_path);
    let output = test_fixtures::process::output_bounded(&mut command, Duration::from_secs(120))
        .expect("ffmpeg re-wrap");
    assert!(output.status.success(), "ffmpeg -f obu re-wrap of the MKV");
    let stream = std::fs::read(&obu_path).expect("read re-wrapped OBU stream");
    run(
        "video/av1/av1-1-b8-03-sizeup.mkv",
        &obu_path.to_string_lossy(),
        &stream,
        false,
        &mut tally,
    );
    eprintln!(
        "oracle: {} frame headers, {} tile groups, {} field comparisons",
        tally.frames, tally.tile_groups, tally.fields
    );
}
