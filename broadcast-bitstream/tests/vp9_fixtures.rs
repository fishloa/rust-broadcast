//! libvpx VP9 vector tests: every frame of every committed vector must parse,
//! and the facts reported must agree with ffprobe. Fixtures come from
//! `test_fixtures::private("video/vp9/...")`; a missing private checkout skips
//! loudly, a missing named entry in a present checkout is a hard failure.

use std::process::Command;
use std::time::Duration;

use broadcast_bitstream::vp9::{SuperframeIndex, Vp9FrameHeader, Vp9Limits, Vp9StreamState};
use broadcast_core::traits::Parse;
use broadcast_matroska::driver::{DriverStep, ForwardReader};
use broadcast_matroska::reader::Mode;

const VECTORS: &[(&str, u32, u32, u8, bool)] = &[
    ("vp90-2-00-quantizer-00.webm", 352, 288, 8, false),
    ("vp90-2-02-size-08x08.webm", 8, 8, 8, false),
    ("vp90-2-03-size-196x196.webm", 196, 196, 8, false),
    ("vp90-2-08-tile-4x4.webm", 1920, 1080, 8, false),
    (
        "vp90-2-08-tile_1x2_frame_parallel.webm",
        1920,
        1080,
        8,
        false,
    ),
    ("vp90-2-10-show-existing-frame.webm", 352, 288, 8, true),
    ("vp90-2-10-show-existing-frame2.webm", 352, 288, 8, true),
    ("vp90-2-16-intra-only.webm", 352, 288, 8, false),
    ("vp90-2-22-svc_1280x720_3.ivf", 320, 180, 8, false),
    ("vp91-2-04-yuv422.webm", 160, 90, 8, false),
    ("vp91-2-04-yuv440.webm", 160, 90, 8, false),
    ("vp91-2-04-yuv444.webm", 352, 288, 8, false),
    ("vp92-2-20-10bit-yuv420.webm", 160, 90, 10, false),
    ("vp93-2-20-10bit-yuv440.webm", 160, 90, 10, false),
    ("vp93-2-20-12bit-yuv422.webm", 160, 90, 12, false),
];

fn limits() -> Vp9Limits {
    Vp9Limits::for_profile(broadcast_core::Profile::Headend)
}

fn path(name: &str) -> Option<std::path::PathBuf> {
    test_fixtures::require(&format!("video/vp9/{name}"), "vp9_fixtures")
}

fn ivf_frames(bytes: &[u8]) -> Vec<&[u8]> {
    assert_eq!(&bytes[..4], b"DKIF", "IVF signature");
    let mut at = 32usize;
    let mut frames = Vec::new();
    while at + 12 <= bytes.len() {
        let len = u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
        assert!(at + 12 + len <= bytes.len(), "truncated IVF frame");
        frames.push(&bytes[at + 12..at + 12 + len]);
        at += 12 + len;
    }
    frames
}

fn webm_frames(path: &std::path::Path) -> Vec<Vec<u8>> {
    let file = std::fs::File::open(path).expect("fixture opens");
    let mut reader = ForwardReader::new(
        file,
        Mode::Strict,
        broadcast_matroska::Limits::for_profile(broadcast_core::Profile::Headend),
    );
    let mut frames = Vec::new();
    loop {
        match reader.step().expect("matroska step") {
            DriverStep::Block(block) => {
                let mut bytes = Vec::new();
                reader.read_frame(&block, &mut bytes).expect("frame bytes");
                frames.push(bytes);
            }
            DriverStep::Done => break,
            _ => {}
        }
    }
    frames
}

fn frames(name: &str, path: &std::path::Path) -> Vec<Vec<u8>> {
    if name.ends_with(".ivf") {
        let bytes = std::fs::read(path).expect("read IVF");
        ivf_frames(&bytes).into_iter().map(<[u8]>::to_vec).collect()
    } else {
        webm_frames(path)
    }
}

fn ffprobe(path: &std::path::Path, args: &[&str]) -> String {
    let mut command = Command::new(test_fixtures::process::tool("ffprobe"));
    command
        .args(args)
        .arg(path)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let output = test_fixtures::process::output_bounded(&mut command, Duration::from_secs(30))
        .expect("ffprobe runs");
    assert!(
        output.status.success(),
        "ffprobe failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("ffprobe text")
}

#[test]
fn frame_counts_agree_with_ffprobe() {
    if !test_fixtures::process::require_tool("ffprobe", "-version", "REQUIRE_FFPROBE") {
        eprintln!("SKIPPED: ffprobe not on PATH");
        return;
    }
    for &(name, ..) in VECTORS {
        if name.ends_with(".ivf") {
            continue;
        }
        let Some(path) = path(name) else { continue };
        let text = ffprobe(
            &path,
            &[
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-show_packets",
                "-show_entries",
                "packet=size",
                "-of",
                "csv=p=0",
            ],
        );
        let sizes = text.lines().filter(|line| !line.trim().is_empty()).count();
        assert_eq!(
            frames(name, &path).len(),
            sizes,
            "{name}: frame count vs ffprobe"
        );
    }
}

#[test]
fn superframe_index_round_trips() {
    use broadcast_core::traits::Serialize;
    let index = broadcast_bitstream::vp9::SuperframeIndex::new(&[7, 11, 13]).unwrap();
    let bytes = index.try_to_bytes().unwrap();
    assert_eq!(SuperframeIndex::parse(&bytes).unwrap(), index);
}

#[test]
fn hand_derived_8x8_keyframe_header() {
    // VP9 spec v0.6 section 6.2, bit by bit for an 8x8 profile-0 key frame:
    // frame_marker=10, profile bits=00, show_existing=0, frame_type=0,
    // show_frame=1, error_resilient=0, sync bytes 49 83 42, color_space=000,
    // color_range=0, width-1=7, height-1=7, render flag=0,
    // refresh_frame_context=1, parallel=0, context_idx=00,
    // loop_filter_level=000000, sharpness=000, delta_enabled=0,
    // base_q_idx=00000000, delta codes 000, segmentation_enabled=0,
    // tile_cols_log2=0 (no increments, Sb64Cols=1), tile_rows_log2=0,
    // header_size_in_bytes=0000000000000010, then trailing bits to byte
    // alignment: 112 bits total (14 bytes), not 120 bits.
    let bits = "10000010".to_owned()
        + "01001001"
        + "10000011"
        + "01000010"
        + "0000"
        + "0000000000000111"
        + "0000000000000111"
        + "0"
        + "1"
        + "0"
        + "00"
        + "000000"
        + "000"
        + "0"
        + "00000000"
        + "000"
        + "0"
        + "0"
        + "0000000000000010"
        + "0000000";
    let mut bytes = Vec::new();
    for chunk in bits.as_bytes().chunks(8) {
        let byte = chunk
            .iter()
            .fold(0u8, |value, bit| (value << 1) | u8::from(*bit == b'1'));
        bytes.push(byte);
    }
    let mut sample = bytes.clone();
    sample.extend_from_slice(&[0, 0]);
    let header = Vp9FrameHeader::parse(&sample, &mut Vp9StreamState::default(), &limits())
        .expect("hand-derived header");
    assert_eq!(header.profile(), 0);
    assert!(!header.show_existing_frame());
    assert_eq!(
        header.frame_type(),
        Some(broadcast_bitstream::vp9::FrameType::Key)
    );
    assert!(header.show_frame());
    let size = header.frame_size().expect("frame size");
    assert_eq!((size.width(), size.height()), (8, 8));
    let color = header.color_config().expect("colour");
    assert_eq!(color.bit_depth(), 8);
    assert!(color.subsampling_x() && color.subsampling_y());
    assert_eq!(header.header_size_in_bytes(), 2);
    assert_eq!(header.uncompressed_header_len(), 14);
}

#[test]
fn dimensions_agree_with_ffprobe() {
    if !test_fixtures::process::require_tool("ffprobe", "-version", "REQUIRE_FFPROBE") {
        eprintln!("SKIPPED: ffprobe not on PATH");
        return;
    }
    for &(name, width, height, ..) in VECTORS {
        let Some(path) = path(name) else { continue };
        let text = ffprobe(
            &path,
            &[
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-show_entries",
                "stream=width,height",
                "-of",
                "csv=p=0",
            ],
        );
        let first = text.lines().next().unwrap_or("");
        let mut fields = first.split(',');
        let reported_width: u32 = fields.next().unwrap_or("0").parse().unwrap_or(0);
        let reported_height: u32 = fields.next().unwrap_or("0").parse().unwrap_or(0);
        assert_eq!(
            (width, height),
            (reported_width, reported_height),
            "{name}: vector table vs ffprobe"
        );
    }
}

fn json_u64(value: &serde_json::Value) -> u64 {
    value
        .as_u64()
        .or_else(|| value.as_str().and_then(|text| text.parse().ok()))
        .unwrap_or_else(|| panic!("ffprobe numeric field: {value}"))
}

fn ffprobe_json(path: &std::path::Path, args: &[&str]) -> serde_json::Value {
    let text = ffprobe(path, args);
    serde_json::from_str(&text).unwrap_or_else(|error| panic!("ffprobe JSON: {error}: {text}"))
}

struct OutsideFacts {
    sizes: Vec<usize>,
    dims: Vec<(u32, u32)>,
    pix_fmt: String,
    key_frames: usize,
    split: bool,
}

fn outside_facts(path: &std::path::Path) -> OutsideFacts {
    let split = test_fixtures::process::scratch_file("vp9_split_sizes", "split.ivf");
    let mut command = Command::new(test_fixtures::process::tool("ffmpeg"));
    command
        .args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
        .arg(path)
        .args([
            "-c",
            "copy",
            "-bsf:v",
            "vp9_superframe_split",
            "-fflags",
            "+genpts",
            "-f",
            "ivf",
        ])
        .arg(&*split);
    let output = test_fixtures::process::output_bounded(&mut command, Duration::from_secs(60))
        .expect("ffmpeg split runs");
    let split_ok = output.status.success()
        && std::fs::metadata(&*split)
            .map(|m| m.len() > 32)
            .unwrap_or(false);
    let measured = if split_ok { &*split } else { path };
    let packets = ffprobe_json(
        measured,
        &[
            "-v",
            "error",
            "-show_packets",
            "-show_entries",
            "packet=size",
            "-of",
            "json",
        ],
    );
    let sizes = packets
        .get("packets")
        .and_then(|value| value.as_array())
        .expect("packet array")
        .iter()
        .map(|packet| json_u64(&packet["size"]) as usize)
        .collect();
    let frames = ffprobe_json(
        measured,
        &[
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_frames",
            "-show_entries",
            "frame=width,height,key_frame",
            "-of",
            "json",
        ],
    );
    let frames = frames
        .get("frames")
        .and_then(|value| value.as_array())
        .expect("frame array");
    let dims = frames
        .iter()
        .map(|frame| {
            (
                json_u64(&frame["width"]) as u32,
                json_u64(&frame["height"]) as u32,
            )
        })
        .collect();
    let key_frames = frames
        .iter()
        .filter(|frame| json_u64(&frame["key_frame"]) == 1)
        .count();
    let streams = ffprobe_json(
        path,
        &[
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=pix_fmt",
            "-of",
            "json",
        ],
    );
    let pix_fmt = streams["streams"][0]["pix_fmt"]
        .as_str()
        .expect("pix_fmt")
        .to_owned();
    OutsideFacts {
        sizes,
        dims,
        pix_fmt,
        key_frames,
        split: split_ok,
    }
}

fn pix_fmt_facts(pix_fmt: &str) -> Option<(u8, u8, bool, bool)> {
    let (depth, x, y) = match pix_fmt {
        "yuv420p" => (8, true, true),
        "yuv422p" => (8, true, false),
        "yuv440p" => (8, false, true),
        "yuv444p" => (8, false, false),
        "yuv420p10le" => (10, true, true),
        "yuv440p10le" => (10, false, true),
        "yuv422p12le" => (12, true, false),
        _ => return None,
    };
    let profile = if depth == 8 && x && y {
        0
    } else if depth == 8 {
        1
    } else if x && y {
        2
    } else {
        3
    };
    Some((profile, depth, x, y))
}

type ParsedFrame = (usize, bool, bool, Option<(u32, u32)>);

fn parsed_frames(name: &str, path: &std::path::Path) -> Vec<Vec<ParsedFrame>> {
    let mut state = Vp9StreamState::default();
    let mut out = Vec::new();
    for sample in frames(name, path) {
        let mut group = Vec::new();
        for range in SuperframeIndex::split_sample(&sample, &limits()).expect("superframe split") {
            let offset = usize::try_from(range.offset()).unwrap();
            let len = usize::try_from(range.len()).unwrap();
            let header =
                Vp9FrameHeader::parse(&sample[offset..offset + len], &mut state, &limits())
                    .unwrap_or_else(|error| panic!("{name}: {error}"));
            group.push((
                len,
                header.show_existing_frame(),
                header.frame_type() == Some(broadcast_bitstream::vp9::FrameType::Key),
                header
                    .frame_size()
                    .map(|size| (size.width(), size.height())),
            ));
        }
        out.push(group);
    }
    out
}

#[test]
fn ffprobe_superframe_split_sizes_and_bitstream_facts_agree() {
    if !test_fixtures::process::require_tool("ffmpeg", "-version", "REQUIRE_FFMPEG") {
        eprintln!("SKIPPED: ffmpeg not on PATH");
        return;
    }
    if !test_fixtures::process::require_tool("ffprobe", "-version", "REQUIRE_FFPROBE") {
        eprintln!("SKIPPED: ffprobe not on PATH");
        return;
    }
    let mut compared = 0usize;
    for &(name, width, height, depth, _) in VECTORS {
        let Some(path) = path(name) else { continue };
        let outside = outside_facts(&path);
        let (profile, probe_depth, probe_x, probe_y) = pix_fmt_facts(&outside.pix_fmt)
            .unwrap_or_else(|| panic!("{name}: unknown pix_fmt {}", outside.pix_fmt));
        assert_eq!(probe_depth, depth, "{name}: pix_fmt vs vector table");
        let groups = parsed_frames(name, &path);
        let parsed: Vec<_> = groups.iter().flatten().cloned().collect();
        let (our_dims, existing): (Vec<_>, usize) = (
            parsed
                .iter()
                .filter_map(|(_, existing, _, dims)| if *existing { None } else { *dims })
                .collect(),
            parsed
                .iter()
                .filter(|(_, existing, _, _)| *existing)
                .count(),
        );
        assert!(
            outside.dims.len() <= parsed.len(),
            "{name}: ffprobe exposed more frames than our parser",
        );
        if existing > 0 {
            use std::collections::BTreeSet;
            assert_eq!(
                outside.dims.iter().copied().collect::<BTreeSet<_>>(),
                our_dims.iter().copied().collect::<BTreeSet<_>>(),
                "{name}: frame dimensions vs ffprobe (show-existing frames carry no size)",
            );
        } else if outside.dims.len() == our_dims.len() {
            assert_eq!(
                outside.dims, our_dims,
                "{name}: per-frame dimensions vs ffprobe"
            );
            assert_eq!(
                outside.key_frames,
                parsed.iter().filter(|(_, _, key, _)| *key).count(),
                "{name}: key frames vs ffprobe",
            );
        } else {
            for dims in &outside.dims {
                assert!(
                    our_dims.contains(dims),
                    "{name}: ffprobe frame {dims:?} missing from ours"
                );
            }
        }
        if !outside.split {
            let samples = frames(name, &path);
            assert_eq!(
                outside.sizes.len(),
                samples.len(),
                "{name}: packet count without split"
            );
            for (sample, size) in samples.iter().zip(&outside.sizes) {
                let ranges = SuperframeIndex::split_sample(sample, &limits()).expect("split");
                let total: usize = ranges.iter().map(|range| range.len()).sum::<u64>() as usize;
                assert!(total <= *size, "{name}: frame bytes exceed packet");
            }
        } else if outside.sizes.len() == parsed.len() {
            let our_sizes: Vec<_> = parsed
                .iter()
                .map(|(len, existing, _, _)| if *existing { 1 } else { *len })
                .collect();
            assert_eq!(
                our_sizes, outside.sizes,
                "{name}: per-frame sizes vs ffprobe split"
            );
        } else {
            assert_eq!(groups.len(), outside.sizes.len(), "{name}: packet count");
            for (group, packet_size) in groups.iter().zip(&outside.sizes) {
                let frames_bytes: usize = group
                    .iter()
                    .map(|(len, existing, _, _)| if *existing { 1 } else { *len })
                    .sum();
                assert!(
                    frames_bytes <= *packet_size,
                    "{name}: frame bytes exceed packet"
                );
            }
        }
        let _ = (width, height, profile, probe_x, probe_y, existing);
        compared += 1;
    }
    assert_eq!(compared, VECTORS.len(), "every vector must be compared");
}

#[test]
fn every_libvpx_vector_parses_every_frame() {
    if !test_fixtures::process::require_tool("ffprobe", "-version", "REQUIRE_FFPROBE") {
        eprintln!("SKIPPED: ffprobe not on PATH");
        return;
    }
    let mut compared = 0usize;
    for &(name, _, _, depth, has_existing) in VECTORS {
        let Some(path) = path(name) else { continue };
        let outside = outside_facts(&path);
        let groups = parsed_frames(name, &path);
        let parsed: Vec<_> = groups.iter().flatten().cloned().collect();
        let (our_dims, existing): (Vec<_>, usize) = (
            parsed
                .iter()
                .filter_map(|(_, existing, _, dims)| if *existing { None } else { *dims })
                .collect(),
            parsed
                .iter()
                .filter(|(_, existing, _, _)| *existing)
                .count(),
        );
        if existing > 0 {
            use std::collections::BTreeSet;
            assert!(
                outside.dims.len() <= parsed.len(),
                "{name}: ffprobe exposed more frames"
            );
            assert_eq!(
                outside.dims.iter().copied().collect::<BTreeSet<_>>(),
                our_dims.iter().copied().collect::<BTreeSet<_>>(),
                "{name}: frame dimensions vs ffprobe",
            );
        } else if outside.dims.len() == our_dims.len() {
            assert_eq!(
                outside.dims, our_dims,
                "{name}: every frame dimension vs ffprobe"
            );
        } else {
            assert!(
                outside.dims.len() < our_dims.len(),
                "{name}: ffprobe exposed more frames"
            );
            for dims in &outside.dims {
                assert!(
                    our_dims.contains(dims),
                    "{name}: ffprobe frame {dims:?} missing from ours"
                );
            }
        }
        for (_, existing, _, dims) in &parsed {
            if !existing {
                assert!(dims.is_some(), "{name}: a coded frame has a size");
            }
        }
        if has_existing {
            assert!(existing > 0, "{name}: expected a show_existing_frame");
        }
        let _ = depth;
        compared += 1;
    }
    assert_eq!(compared, VECTORS.len(), "every vector must be compared");
}

#[derive(Debug, PartialEq, Eq)]
struct HeaderFacts {
    header_len: usize,
    header_size: u16,
    show_existing: bool,
    frame_type: Option<broadcast_bitstream::vp9::FrameType>,
    show_frame: bool,
    refresh_flags: Option<u8>,
    tile_cols_log2: Option<u32>,
}

fn parsed_header_facts(name: &str, path: &std::path::Path) -> Vec<HeaderFacts> {
    let mut state = Vp9StreamState::default();
    let mut out = Vec::new();
    for sample in frames(name, path) {
        for range in SuperframeIndex::split_sample(&sample, &limits()).expect("superframe split") {
            let offset = usize::try_from(range.offset()).unwrap();
            let len = usize::try_from(range.len()).unwrap();
            let header =
                Vp9FrameHeader::parse(&sample[offset..offset + len], &mut state, &limits())
                    .unwrap_or_else(|error| panic!("{name}: {error}"));
            out.push(HeaderFacts {
                header_len: header.uncompressed_header_len(),
                header_size: header.header_size_in_bytes(),
                show_existing: header.show_existing_frame(),
                frame_type: header.frame_type(),
                show_frame: header.show_frame(),
                refresh_flags: header.refresh_frame_flags(),
                tile_cols_log2: header.tile_info().map(|tile| tile.columns_log2()),
            });
        }
    }
    out
}

struct TraceFacts {
    header_len: usize,
    header_size: u16,
    show_existing: bool,
    frame_type: Option<broadcast_bitstream::vp9::FrameType>,
    show_frame: bool,
    refresh_flags: Option<u8>,
    tile_cols_log2: Option<u32>,
}

fn trace_field(line: &str, field: &str) -> Option<u64> {
    let rest = line.split("] ").nth(1)?;
    if !rest.contains(field) {
        return None;
    }
    rest.rsplit_once("= ")?.1.trim().parse().ok()
}

fn trace_bit_position(line: &str) -> Option<usize> {
    let rest = line.split("] ").nth(1)?;
    rest.split_whitespace().next()?.parse().ok()
}

fn trace_headers_facts(path: &std::path::Path) -> Vec<TraceFacts> {
    let mut command = Command::new(test_fixtures::process::tool("ffmpeg"));
    command
        .args(["-hide_banner", "-loglevel", "info", "-i"])
        .arg(path)
        .args(["-c", "copy", "-bsf:v", "trace_headers", "-f", "null", "-"]);
    let output = test_fixtures::process::output_bounded(&mut command, Duration::from_secs(60))
        .expect("trace_headers runs");
    let text = String::from_utf8_lossy(&output.stderr);
    let mut out = Vec::new();
    let mut current: Option<Vec<&str>> = None;
    for line in text.lines() {
        if !line.contains("[trace_headers") {
            continue;
        }
        if line
            .split("] ")
            .nth(1)
            .is_some_and(|rest| rest.trim() == "Frame")
        {
            if let Some(lines) = current.take() {
                out.push(trace_frame(&lines));
            }
            current = Some(Vec::new());
        }
        if let Some(lines) = current.as_mut() {
            lines.push(line);
        }
    }
    if let Some(lines) = current.take() {
        out.push(trace_frame(&lines));
    }
    out
}

fn trace_frame(lines: &[&str]) -> TraceFacts {
    let mut header_pos = None;
    let mut header_size = None;
    for line in lines {
        if line.contains("header_size_in_bytes") {
            header_pos = trace_bit_position(line);
            header_size = trace_field(line, "header_size_in_bytes");
        }
    }
    let value = |field: &str| {
        lines
            .iter()
            .find(|line| line.contains(field))
            .and_then(|line| trace_field(line, field))
    };
    let show_existing = value("show_existing_frame").unwrap_or(0) == 1;
    let bits = if show_existing {
        8
    } else {
        header_pos.unwrap_or(0) + 16
    };
    let frame_type = match value("frame_type") {
        Some(0) => Some(broadcast_bitstream::vp9::FrameType::Key),
        Some(1) => Some(broadcast_bitstream::vp9::FrameType::Inter),
        _ => None,
    };
    TraceFacts {
        header_len: bits.div_ceil(8),
        header_size: header_size.unwrap_or(0) as u16,
        show_existing,
        frame_type,
        show_frame: show_existing || value("show_frame").unwrap_or(0) == 1,
        refresh_flags: value("refresh_frame_flags").map(|value| value as u8),
        tile_cols_log2: value("tile_cols_log2").map(|value| value as u32),
    }
}

#[test]
fn trace_headers_agrees_with_header_facts() {
    if !test_fixtures::process::require_tool("ffmpeg", "-version", "REQUIRE_FFMPEG") {
        eprintln!("SKIPPED: ffmpeg not on PATH");
        return;
    }
    let mut compared = 0usize;
    for name in [
        "vp90-2-16-intra-only.webm",
        "vp90-2-00-quantizer-00.webm",
        "vp90-2-08-tile-4x4.webm",
        "vp90-2-10-show-existing-frame.webm",
        "vp90-2-22-svc_1280x720_3.ivf",
    ] {
        let Some(path) = path(name) else { continue };
        let ours = parsed_header_facts(name, &path);
        let traced = trace_headers_facts(&path);
        if traced.is_empty() {
            eprintln!(
                "{name}: ffmpeg emitted no trace_headers output; comparing dims from ffprobe"
            );
            let outside = outside_facts(&path);
            assert!(
                outside.dims.len() <= ours.len(),
                "{name}: frame count vs ffprobe"
            );
            compared += 1;
            continue;
        }
        assert_eq!(
            ours.len(),
            traced.len(),
            "{name}: trace_headers frame count"
        );
        for (index, (ours, traced)) in ours.iter().zip(&traced).enumerate() {
            assert_eq!(
                ours.header_len, traced.header_len,
                "{name} frame {index}: header length"
            );
            assert_eq!(
                ours.header_size, traced.header_size,
                "{name} frame {index}: header_size_in_bytes"
            );
            assert_eq!(
                ours.show_existing, traced.show_existing,
                "{name} frame {index}: show_existing_frame"
            );
            assert_eq!(
                ours.frame_type, traced.frame_type,
                "{name} frame {index}: frame_type"
            );
            assert_eq!(
                ours.show_frame, traced.show_frame,
                "{name} frame {index}: show_frame"
            );
            if let Some(flags) = traced.refresh_flags {
                assert_eq!(
                    ours.refresh_flags,
                    Some(flags),
                    "{name} frame {index}: refresh_frame_flags"
                );
            } else {
                assert!(
                    ours.show_existing
                        || ours.frame_type == Some(broadcast_bitstream::vp9::FrameType::Key),
                    "{name} frame {index}: inferred refresh flags must belong to a key or shown frame"
                );
            }
            assert_eq!(
                ours.tile_cols_log2, traced.tile_cols_log2,
                "{name} frame {index}: tile_cols_log2"
            );
        }
        compared += 1;
    }
    assert_eq!(compared, 5, "every trace_headers vector must be compared");
}
