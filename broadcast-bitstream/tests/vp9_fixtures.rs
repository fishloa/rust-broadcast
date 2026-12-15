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
    ("vp90-2-16-intra-only.webm", 352, 288, 8, true),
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
    let bytes = keyframe_8x8("0000000000000010");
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

/// The 8x8 key frame of `hand_derived_8x8_keyframe_header`, with the given
/// 16-bit `header_size_in_bytes`, packed to bytes.
fn keyframe_8x8(header_size_in_bytes: &str) -> Vec<u8> {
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
        + header_size_in_bytes
        + "0000000";
    bits.as_bytes()
        .chunks(8)
        .map(|chunk| {
            chunk
                .iter()
                .fold(0u8, |value, bit| (value << 1) | u8::from(*bit == b'1'))
        })
        .collect()
}

/// §6.1: `header_size_in_bytes == 0` means no compressed header or tiles
/// follow; the rest of the frame is `padding_bit`s that must be 0. Built
/// from the hand-derived 8x8 key frame (no VP9 header serializer exists),
/// with the 16-bit field set to 0 and zero padding appended.
#[test]
fn header_size_zero_reads_padding_to_frame_end() {
    let mut frame = keyframe_8x8("0000000000000000");
    frame.extend_from_slice(&[0; 5]);
    let header = Vp9FrameHeader::parse(&frame, &mut Vp9StreamState::default(), &limits())
        .expect("padded frame");
    assert_eq!(header.header_size_in_bytes(), 0);
    assert_eq!(header.uncompressed_header_len(), frame.len());
    assert_eq!(
        broadcast_bitstream::vp9::uncompressed_header_len(
            &frame,
            &Vp9StreamState::default(),
            &limits()
        )
        .expect("free function"),
        frame.len()
    );

    let bare = keyframe_8x8("0000000000000000");
    let header = Vp9FrameHeader::parse(&bare, &mut Vp9StreamState::default(), &limits())
        .expect("no padding bytes");
    assert_eq!(header.uncompressed_header_len(), bare.len());

    let mut dirty = frame.clone();
    *dirty.last_mut().unwrap() = 0x01;
    assert!(
        Vp9FrameHeader::parse(&dirty, &mut Vp9StreamState::default(), &limits()).is_err(),
        "a non-zero padding_bit is malformed"
    );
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

/// Per-frame sizes after FFmpeg's `vp9_superframe_split`, read from
/// `framehash` (no re-muxing, so no container can re-merge the frames).
/// `-copyinkf` keeps the packets before the first key frame, which a stream
/// copy otherwise drops (the intra-only vector starts with intra-only frames).
fn split_sizes(path: &std::path::Path) -> Vec<usize> {
    let mut command = Command::new(test_fixtures::process::tool("ffmpeg"));
    command
        .args(["-hide_banner", "-loglevel", "error", "-i"])
        .arg(path)
        .args([
            "-map",
            "0:v:0",
            "-c",
            "copy",
            "-copyinkf",
            "-bsf:v",
            "vp9_superframe_split",
            "-f",
            "framehash",
            "-hash",
            "md5",
            "-",
        ])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let output = test_fixtures::process::output_bounded(&mut command, Duration::from_secs(60))
        .expect("ffmpeg split runs");
    assert!(
        output.status.success(),
        "ffmpeg split failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .expect("framehash text")
        .lines()
        .filter(|line| !line.starts_with('#') && !line.trim().is_empty())
        .map(|line| {
            line.split(',')
                .nth(4)
                .and_then(|size| size.trim().parse().ok())
                .unwrap_or_else(|| panic!("framehash size column: {line}"))
        })
        .collect()
}

#[derive(Debug, PartialEq, Eq)]
struct OutputFrame {
    width: u32,
    height: u32,
    key: bool,
    profile: u8,
    depth: u8,
    subsampling_x: bool,
    subsampling_y: bool,
}

fn pix_fmt_facts(pix_fmt: &str) -> (u8, bool, bool) {
    match pix_fmt {
        "yuv420p" => (8, true, true),
        "yuv422p" => (8, true, false),
        "yuv440p" => (8, false, true),
        "yuv444p" => (8, false, false),
        "yuv420p10le" => (10, true, true),
        "yuv440p10le" => (10, false, true),
        "yuv422p12le" => (12, true, false),
        _ => panic!("unmapped pix_fmt {pix_fmt}"),
    }
}

/// Every frame FFmpeg's decoder outputs, in output order, with the profile
/// the stream reports.
fn decoded_frames(path: &std::path::Path) -> Vec<OutputFrame> {
    let streams = ffprobe_json(
        path,
        &[
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=profile",
            "-of",
            "json",
        ],
    );
    let profile_text = streams["streams"][0]["profile"]
        .as_str()
        .expect("stream profile");
    let profile: u8 = profile_text
        .strip_prefix("Profile ")
        .and_then(|number| number.parse().ok())
        .unwrap_or_else(|| panic!("ffprobe profile {profile_text}"));
    let frames = ffprobe_json(
        path,
        &[
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_frames",
            "-show_entries",
            "frame=width,height,key_frame,pix_fmt",
            "-of",
            "json",
        ],
    );
    frames
        .get("frames")
        .and_then(|value| value.as_array())
        .expect("frame array")
        .iter()
        .map(|frame| {
            let (depth, subsampling_x, subsampling_y) =
                pix_fmt_facts(frame["pix_fmt"].as_str().expect("frame pix_fmt"));
            OutputFrame {
                width: json_u64(&frame["width"]) as u32,
                height: json_u64(&frame["height"]) as u32,
                key: json_u64(&frame["key_frame"]) == 1,
                profile,
                depth,
                subsampling_x,
                subsampling_y,
            }
        })
        .collect()
}

struct ParsedFrame {
    len: usize,
    profile: u8,
    show_existing: bool,
    output: Option<OutputFrame>,
}

/// Our frames in decode order. A shown frame also yields the facts of the
/// picture it outputs: a coded frame its own, a `show_existing_frame` the
/// stored picture its `frame_to_show_map_idx` names (size from the caller's
/// state; key-ness from the frame that last refreshed that slot).
fn parsed_frames(name: &str, path: &std::path::Path) -> Vec<ParsedFrame> {
    let mut state = Vp9StreamState::default();
    let mut slot_key = [None::<bool>; 8];
    let mut out = Vec::new();
    for sample in frames(name, path) {
        for range in SuperframeIndex::split_sample(&sample, &limits()).expect("superframe split") {
            let offset = usize::try_from(range.offset()).unwrap();
            let len = usize::try_from(range.len()).unwrap();
            let header =
                Vp9FrameHeader::parse(&sample[offset..offset + len], &mut state, &limits())
                    .unwrap_or_else(|error| panic!("{name}: {error}"));
            let output = if header.show_existing_frame() {
                let slot = usize::from(header.frame_to_show_map_idx().expect("map idx"));
                let size = state
                    .slot_size(slot)
                    .unwrap_or_else(|| panic!("{name}: shown slot {slot} has a size"));
                let color = state.last_color().expect("stream colour");
                Some(OutputFrame {
                    width: size.width(),
                    height: size.height(),
                    key: slot_key[slot].unwrap_or_else(|| panic!("{name}: slot {slot} filled")),
                    profile: header.profile(),
                    depth: color.bit_depth(),
                    subsampling_x: color.subsampling_x(),
                    subsampling_y: color.subsampling_y(),
                })
            } else {
                let key = header.frame_type() == Some(broadcast_bitstream::vp9::FrameType::Key);
                let flags = header.refresh_frame_flags().expect("refresh flags");
                for (slot, entry) in slot_key.iter_mut().enumerate() {
                    if flags & (1 << slot) != 0 {
                        *entry = Some(key);
                    }
                }
                header.show_frame().then(|| {
                    let size = header.frame_size().expect("coded frame size");
                    let color = header.color_config().expect("coded frame colour");
                    OutputFrame {
                        width: size.width(),
                        height: size.height(),
                        key,
                        profile: header.profile(),
                        depth: color.bit_depth(),
                        subsampling_x: color.subsampling_x(),
                        subsampling_y: color.subsampling_y(),
                    }
                })
            };
            out.push(ParsedFrame {
                len,
                profile: header.profile(),
                show_existing: header.show_existing_frame(),
                output,
            });
        }
    }
    out
}

/// Exact split frame count per vector, as FFmpeg 8.1's `vp9_superframe_split`
/// reports it.
const SPLIT_FRAMES: &[(&str, usize)] = &[
    ("vp90-2-00-quantizer-00.webm", 2),
    ("vp90-2-02-size-08x08.webm", 10),
    ("vp90-2-03-size-196x196.webm", 10),
    ("vp90-2-08-tile-4x4.webm", 5),
    ("vp90-2-08-tile_1x2_frame_parallel.webm", 11),
    ("vp90-2-10-show-existing-frame.webm", 17),
    ("vp90-2-10-show-existing-frame2.webm", 17),
    ("vp90-2-16-intra-only.webm", 10),
    ("vp90-2-22-svc_1280x720_3.ivf", 60),
    ("vp91-2-04-yuv422.webm", 11),
    ("vp91-2-04-yuv440.webm", 11),
    ("vp91-2-04-yuv444.webm", 11),
    ("vp92-2-20-10bit-yuv420.webm", 11),
    ("vp93-2-20-10bit-yuv440.webm", 24),
    ("vp93-2-20-12bit-yuv422.webm", 11),
];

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
    assert_eq!(SPLIT_FRAMES.len(), VECTORS.len());
    if path(VECTORS[0].0).is_none() {
        eprintln!("SKIPPED: private VP9 vectors not checked out");
        return;
    }
    let mut compared = 0usize;
    for (&(name, width, height, depth, has_existing), &(split_name, split_count)) in
        VECTORS.iter().zip(SPLIT_FRAMES)
    {
        assert_eq!(name, split_name);
        let Some(path) = path(name) else { continue };
        let parsed = parsed_frames(name, &path);
        let outside_sizes = split_sizes(&path);
        assert_eq!(
            outside_sizes.len(),
            split_count,
            "{name}: ffmpeg split frame count"
        );
        let our_sizes: Vec<usize> = parsed.iter().map(|frame| frame.len).collect();
        assert_eq!(
            our_sizes, outside_sizes,
            "{name}: per-frame sizes vs ffmpeg vp9_superframe_split"
        );
        let decoded = decoded_frames(&path);
        let ours: Vec<&OutputFrame> = parsed
            .iter()
            .filter_map(|frame| frame.output.as_ref())
            .collect();
        assert_eq!(
            ours.len(),
            decoded.len(),
            "{name}: shown frame count vs ffprobe"
        );
        for (index, (ours, theirs)) in ours.iter().zip(&decoded).enumerate() {
            assert_eq!(*ours, theirs, "{name} output frame {index} vs ffprobe");
        }
        let stream_profile = decoded.first().expect("a decoded frame").profile;
        for (index, frame) in parsed.iter().enumerate() {
            assert_eq!(
                frame.profile, stream_profile,
                "{name} frame {index}: profile vs ffprobe"
            );
        }
        assert_eq!(
            (decoded[0].width, decoded[0].height, decoded[0].depth),
            (width, height, depth),
            "{name}: first output frame vs vector table"
        );
        assert_eq!(
            parsed.iter().any(|frame| frame.show_existing),
            has_existing,
            "{name}: show_existing_frame presence"
        );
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
    if path(VECTORS[0].0).is_none() {
        eprintln!("SKIPPED: private VP9 vectors not checked out");
        return;
    }
    let mut compared = 0usize;
    for &(name, _, _, depth, _) in VECTORS {
        let Some(path) = path(name) else { continue };
        let parsed = parsed_frames(name, &path);
        let decoded = decoded_frames(&path);
        let our_dims: Vec<(u32, u32)> = parsed
            .iter()
            .filter_map(|frame| frame.output.as_ref())
            .map(|frame| (frame.width, frame.height))
            .collect();
        let their_dims: Vec<(u32, u32)> = decoded
            .iter()
            .map(|frame| (frame.width, frame.height))
            .collect();
        assert_eq!(
            our_dims, their_dims,
            "{name}: every output frame dimension vs ffprobe"
        );
        for (index, frame) in parsed.iter().filter_map(|f| f.output.as_ref()).enumerate() {
            assert_eq!(frame.depth, depth, "{name} output frame {index}: bit depth");
        }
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
        .args([
            "-map",
            "0:v:0",
            "-c",
            "copy",
            "-copyinkf",
            "-bsf:v",
            "trace_headers",
            "-f",
            "null",
            "-",
        ]);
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
        lines
            .iter()
            .find(|line| line.contains("frame_to_show_map_idx"))
            .and_then(|line| trace_bit_position(line))
            .expect("show-existing frame traces frame_to_show_map_idx")
            + 3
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
    if path(VECTORS[0].0).is_none() {
        eprintln!("SKIPPED: private VP9 vectors not checked out");
        return;
    }
    let mut compared = 0usize;
    for &(name, split_count) in SPLIT_FRAMES {
        let Some(path) = path(name) else { continue };
        let ours = parsed_header_facts(name, &path);
        let traced = trace_headers_facts(&path);
        assert_eq!(
            traced.len(),
            split_count,
            "{name}: trace_headers frame count"
        );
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
            } else if ours.show_existing {
                assert_eq!(
                    ours.refresh_flags,
                    Some(0),
                    "{name} frame {index}: a shown existing frame refreshes nothing"
                );
            } else {
                assert_eq!(
                    ours.frame_type,
                    Some(broadcast_bitstream::vp9::FrameType::Key),
                    "{name} frame {index}: only a key frame infers refresh_frame_flags"
                );
                assert_eq!(
                    ours.refresh_flags,
                    Some(0xFF),
                    "{name} frame {index}: a key frame refreshes every slot"
                );
            }
            assert_eq!(
                ours.tile_cols_log2, traced.tile_cols_log2,
                "{name} frame {index}: tile_cols_log2"
            );
        }
        compared += 1;
    }
    assert_eq!(
        compared,
        SPLIT_FRAMES.len(),
        "every trace_headers vector must be compared"
    );
}
