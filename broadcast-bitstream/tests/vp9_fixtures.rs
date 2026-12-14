//! libvpx VP9 vector tests: every frame of every committed vector must parse,
//! and the facts reported must agree with ffprobe. Fixtures come from
//! `test_fixtures::private("video/vp9/...")`; a missing private checkout skips
//! loudly, a missing named entry in a present checkout is a hard failure.

use std::process::Command;
use std::time::Duration;

use broadcast_bitstream::vp9::{
    SuperframeIndex, Vp9FrameHeader, Vp9Limits, Vp9StreamState, uncompressed_header_len,
};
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
        .arg(&path)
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
fn every_libvpx_vector_parses_every_frame() {
    for &(name, width, height, depth, has_existing) in VECTORS {
        let Some(path) = path(name) else { continue };
        let frames = frames(name, &path);
        assert!(!frames.is_empty(), "{name}: no frames");
        let mut state = Vp9StreamState::default();
        let mut existing = 0usize;
        for (ordinal, frame) in frames.iter().enumerate() {
            let ranges = SuperframeIndex::split_sample(frame, &limits())
                .unwrap_or_else(|error| panic!("{name} frame {ordinal}: {error}"));
            assert!(!ranges.is_empty(), "{name} frame {ordinal}: no frames");
            for range in &ranges {
                let offset = usize::try_from(range.offset()).unwrap();
                let len = usize::try_from(range.len()).unwrap();
                let frame_bytes = &frame[offset..offset + len];
                let header = Vp9FrameHeader::parse(frame_bytes, Some(&state), Some(&limits()))
                    .unwrap_or_else(|error| {
                        panic!("{name} frame {ordinal}: header parse failed: {error}; first bytes {:02x?}", &frame_bytes[..frame_bytes.len().min(24)])
                    });
                assert_eq!(
                    header.uncompressed_header_len(),
                    uncompressed_header_len(frame_bytes, Some(&state)).unwrap()
                );
                if header.show_existing_frame() {
                    existing += 1;
                    continue;
                }
                if let (Some(size), Some(color)) = (header.frame_size(), header.color_config()) {
                    assert!(
                        size.width() <= width,
                        "{name}: width {} > {width}",
                        size.width()
                    );
                    assert!(
                        size.height() <= height,
                        "{name}: height {} > {height}",
                        size.height()
                    );
                    assert_eq!(color.bit_depth(), depth, "{name}: bit depth");
                    if depth > 8 {
                        assert!(
                            color.subsampling_x() || color.subsampling_y(),
                            "{name}: subsampled"
                        );
                    }
                }
                state
                    .observe(
                        0,
                        color_for(&header, depth),
                        size_for(&header, width, height),
                    )
                    .unwrap();
            }
        }
        if has_existing {
            assert!(existing > 0, "{name}: expected a show_existing_frame");
        }
    }
}

fn color_for(header: &Vp9FrameHeader, depth: u8) -> broadcast_bitstream::vp9::ColorConfig {
    if let Some(color) = header.color_config() {
        return color;
    }
    let _ = depth;
    panic!("expected a colour config");
}

fn size_for(
    header: &Vp9FrameHeader,
    _width: u32,
    _height: u32,
) -> broadcast_bitstream::vp9::FrameSize {
    header.frame_size().expect("expected a frame size")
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
    // header_size_in_bytes=0000000000000010, trailing 7 zero bits.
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
    let header = Vp9FrameHeader::parse(&bytes, None, None).expect("hand-derived header");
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
