//! Oracle test: ffmpeg's `trace_headers` bitstream filter compared with the
//! AV1 facts this crate exposes. No self-computed expectations: every value
//! comes from the decoder-side trace, which prints the bit offset of each
//! syntax element. Skips loudly when ffmpeg is not on PATH.

use std::collections::BTreeMap;
use std::process::Command;
use std::time::Duration;

use broadcast_bitstream::av1::{Av1Limits, FrameHeader, SequenceHeader, walk_low_overhead};

fn limits() -> Av1Limits {
    Av1Limits::for_profile(broadcast_core::Profile::Headend)
}

fn fixture(rel: &str) -> Vec<u8> {
    let path = test_fixtures::private(rel).unwrap_or_else(|| panic!("private AV1 fixture {rel}"));
    std::fs::read(&path).unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()))
}

#[derive(Debug, Default)]
struct ObuTrace {
    fields: BTreeMap<String, (usize, u64)>,
    has_frame_header: bool,
    has_sequence_header: bool,
}

fn parse_trace(stderr: &str) -> Vec<ObuTrace> {
    let mut obus = Vec::new();
    let mut seen_packet = false;
    for line in stderr.lines() {
        let Some(rest) = line.split("] ").nth(1) else {
            continue;
        };
        if rest.starts_with("Packet:") {
            if !seen_packet {
                obus.clear();
                seen_packet = true;
            }
            continue;
        }
        if rest.starts_with("OBU header") {
            obus.push(ObuTrace::default());
            continue;
        }
        if obus.is_empty() {
            continue;
        }
        if rest.starts_with("Frame Header") {
            obus.last_mut().unwrap().has_frame_header = true;
            continue;
        }
        if rest.starts_with("Sequence Header") {
            obus.last_mut().unwrap().has_sequence_header = true;
            continue;
        }
        let mut words = rest.split_whitespace();
        let Ok(bit) = words.next().unwrap_or("").parse::<usize>() else {
            continue;
        };
        let name = words.next().unwrap_or("").to_string();
        let last = words.last().unwrap_or("");
        let Ok(value) = last.parse::<u64>() else {
            continue;
        };
        let fields = &mut obus.last_mut().unwrap().fields;
        fields.entry(name).or_insert((bit, value));
    }
    obus
}

fn trace(path: &str) -> Vec<ObuTrace> {
    if !test_fixtures::process::tool_available("ffmpeg", "-version") {
        eprintln!("SKIP: ffmpeg trace_headers oracle unavailable");
        return Vec::new();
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
    assert!(
        output.status.success(),
        "ffmpeg trace failed: {}",
        String::from_utf8_lossy(&output.stderr)
            .lines()
            .rev()
            .take(4)
            .collect::<Vec<_>>()
            .join("\n")
    );
    parse_trace(&String::from_utf8_lossy(&output.stderr))
}

fn expect(trace: &ObuTrace, name: &str) -> u64 {
    trace
        .fields
        .get(name)
        .unwrap_or_else(|| {
            panic!(
                "ffmpeg trace lacks {name}: {:?}",
                trace.fields.keys().collect::<Vec<_>>()
            )
        })
        .1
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

fn compare(name: &str, path: &str, payload: &[u8]) {
    let oracle = trace(path);
    if oracle.is_empty() {
        return;
    }
    let obus = walk_low_overhead(payload, &limits(), &mut Default::default());
    assert_eq!(
        obus.len(),
        oracle.len(),
        "{name}: OBU count (oracle vs code)"
    );
    let mut sequence: Option<SequenceHeader> = None;
    let mut state = broadcast_bitstream::av1::DecoderState::new();
    for (index, (obu, expected)) in obus.iter().zip(&oracle).enumerate() {
        let oracle_type = expect(expected, "obu_type");
        assert_eq!(
            obu.header().obu_type().code() as u64,
            oracle_type,
            "{name} OBU {index} obu_type"
        );
        if let Some(extension) = obu.header().extension() {
            assert_eq!(
                extension.temporal_id() as u64,
                expect(expected, "temporal_id"),
                "{name} OBU {index} temporal_id"
            );
            assert_eq!(
                extension.spatial_id() as u64,
                expect(expected, "spatial_id"),
                "{name} OBU {index} spatial_id"
            );
        }
        if expected.has_sequence_header {
            let seq = SequenceHeader::parse(obu.payload(), &limits())
                .unwrap_or_else(|e| panic!("{name} sequence header: {e:?}"));
            assert_eq!(
                seq.seq_profile() as u64,
                expect(expected, "seq_profile"),
                "{name} seq_profile"
            );
            assert_eq!(
                u64::from(seq.still_picture()),
                expect(expected, "still_picture"),
                "{name} still_picture"
            );
            assert_eq!(
                u64::from(seq.reduced_still_picture_header()),
                expect(expected, "reduced_still_picture_header"),
                "{name} reduced"
            );
            assert_eq!(
                seq.max_frame_width() as u64 - 1,
                expect(expected, "max_frame_width_minus_1"),
                "{name} max width"
            );
            assert_eq!(
                seq.max_frame_height() as u64 - 1,
                expect(expected, "max_frame_height_minus_1"),
                "{name} max height"
            );
            let high = expect(expected, "high_bitdepth");
            let depth = if seq.seq_profile() == 2 && high == 1 {
                if expect(expected, "twelve_bit") == 1 {
                    12
                } else {
                    10
                }
            } else if high == 1 {
                10
            } else {
                8
            };
            assert_eq!(
                seq.color_config().bit_depth() as u64,
                depth,
                "{name} bit depth"
            );
            assert_eq!(
                u64::from(seq.color_config().mono_chrome()),
                expect(expected, "mono_chrome"),
                "{name} mono"
            );
            assert_eq!(
                seq.color_config().color_range() as u64,
                expect(expected, "color_range"),
                "{name} color range"
            );
            assert_eq!(
                u64::from(seq.film_grain_params_present()),
                expect(expected, "film_grain_params_present"),
                "{name} film grain"
            );
            sequence = Some(seq);
        }
        if expected.has_frame_header {
            let seq = sequence.as_ref().expect("sequence header precedes frame");
            let header = FrameHeader::parse(obu.payload(), seq, &limits(), &mut state)
                .unwrap_or_else(|e| panic!("{name} frame header: {e:?}"));
            assert_eq!(
                u64::from(header.show_existing_frame()),
                expect(expected, "show_existing_frame"),
                "{name} OBU {index} show_existing_frame"
            );
            if let Some(frame_type) = header.frame_type() {
                assert_eq!(
                    frame_type.code() as u64,
                    expect(expected, "frame_type"),
                    "{name} OBU {index} frame_type"
                );
            }
            assert_eq!(
                u64::from(header.show_frame()),
                expect(expected, "show_frame"),
                "{name} OBU {index} show_frame"
            );
            if let Some(map_idx) = header.frame_to_show_map_idx() {
                assert_eq!(
                    map_idx as u64,
                    expect(expected, "frame_to_show_map_idx"),
                    "{name} OBU {index} map idx"
                );
            }
            if let Some((bit, _)) = expected.fields.get("base_q_idx") {
                let end_bit = expected
                    .fields
                    .iter()
                    .filter(|(name, _)| name.contains("zero_bit") || name.contains("trailing"))
                    .map(|(_, value)| value.0)
                    .min();
                assert!(
                    header.header_bits() as usize >= *bit,
                    "{name} OBU {index} header ends before base_q_idx"
                );
                if let Some(end) = end_bit {
                    assert_eq!(
                        header.header_bits() as usize,
                        end,
                        "{name} OBU {index} header end bit"
                    );
                }
            }
        }
    }
}

#[test]
fn ffmpeg_trace_headers_matches_av1_facts() {
    for name in [
        "av1/av1-1-b8-01-size-16x16.ivf",
        "av1/av1-1-b8-01-size-66x66.ivf",
        "av1/av1-1-b10-00-quantizer-00.ivf",
        "av1/av1-1-b8-05-mv.ivf",
        "av1/av1-1-b8-16-intra_only-intrabc-extreme-dv.ivf",
        "av1/av1-1-b8-22-svc-L1T2.ivf",
        "av1/av1-1-b8-22-svc-L2T2.ivf",
        "av1/av1-1-b8-23-film_grain-50.ivf",
        "av1/av1-1-b8-24-monochrome.ivf",
    ] {
        let bytes = fixture(name);
        let payload = ivf_payload(&bytes);
        let path = test_fixtures::private(name)
            .expect("fixture path")
            .to_string_lossy()
            .into_owned();
        compare(name, &path, &payload);
    }
    let mkv = test_fixtures::private("av1/av1-1-b8-03-sizeup.mkv").expect("mkv fixture");
    let oracle = trace(&mkv.to_string_lossy());
    assert!(!oracle.is_empty(), "the sizeup MKV must produce a trace");
}
