//! NAL-unit video in ISOBMFF, `avcC`/`hvcC`/`vvcC`, checked against what independent
//! implementations write and read (`private/specs-verified/de-facto/isobmff/nal-video-isobmff.md`).
//!
//! `fixtures/mp4/nal-video/` holds the same three synthetic streams (AVC, HEVC,
//! VVC) muxed by GPAC `MP4Box`/`gpac`, FFmpeg and Bento4 `mp4mux` (VVC: the first
//! two only; Bento4 cannot write it). Without any tool the tests parse each file,
//! write every configuration box and sample entry back byte for byte and pin the
//! decoded fields. With the tools they compare those fields with what
//! `MP4Box -diso`, `mp4dump` and `ffprobe` print for the same bytes, and write
//! one-field changes of our own back to the tools to see them read the new value.
//! The MPEG conformance suite's VVC files are the third leg.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use broadcast_core::Serialize;
use isobmff::avc_config::AVCConfigurationBox;
use isobmff::hevc_config::HEVCConfigurationBox;
use isobmff::init_segment::sample_entry_variant;
use isobmff::vvc_config::VvcConfigurationBox;
use serde_json::Value;

use crate::mp4ra_fixtures::find;

const DIR: &str = "mp4/nal-video";
const TOOL_DEADLINE: Duration = Duration::from_secs(60);
const HEADER_LEN: usize = 8;
const LENGTH_SIZE_ONE_BYTE: u8 = 0;
const LENGTH_SIZE_TWO_BYTES: u8 = 1;

fn rewrite<T: Serialize<Error = isobmff::error::Error>>(value: &T) -> Vec<u8> {
    let mut out = vec![0u8; value.serialized_len()];
    let n = value.serialize_into(&mut out).expect("serialize");
    out.truncate(n);
    out
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02X}")).collect()
}

fn names() -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(test_fixtures::path(DIR))
        .expect("fixture dir")
        .map(|e| {
            e.expect("entry")
                .file_name()
                .into_string()
                .expect("file name")
        })
        .filter(|n| n.ends_with(".mp4"))
        .collect();
    names.sort();
    names
}

#[derive(Clone)]
enum Config {
    Avc(AVCConfigurationBox),
    Hevc(HEVCConfigurationBox),
    Vvc(VvcConfigurationBox),
}

impl Config {
    fn code(&self) -> &'static [u8; 4] {
        match self {
            Self::Avc(_) => b"avcC",
            Self::Hevc(_) => b"hvcC",
            Self::Vvc(_) => b"vvcC",
        }
    }

    fn bytes(&self) -> Vec<u8> {
        match self {
            Self::Avc(b) => rewrite(b),
            Self::Hevc(b) => rewrite(b),
            Self::Vvc(b) => rewrite(b),
        }
    }
}

fn config_of(data: &[u8], path: &str) -> (Config, Vec<u8>) {
    for (code, parse) in [
        (
            b"avcC",
            (|body: &[u8]| Config::Avc(AVCConfigurationBox::parse_body(body).expect("avcC")))
                as fn(&[u8]) -> Config,
        ),
        (b"hvcC", |body| {
            Config::Hevc(HEVCConfigurationBox::parse_body(body).expect("hvcC"))
        }),
        (b"vvcC", |body| {
            Config::Vvc(VvcConfigurationBox::parse_body(body).expect("vvcC"))
        }),
    ] {
        let mut found = Vec::new();
        find(data, code, &mut found);
        if let Some(raw) = found.into_iter().next() {
            return (parse(&raw[HEADER_LEN..]), raw);
        }
    }
    panic!("{path}: no avcC, hvcC or vvcC");
}

fn summary(config: &Config) -> String {
    match config {
        Config::Avc(b) => {
            let c = &b.config;
            format!(
                "avcC p={} c={:02x} l={} ls={} ext=({:?},{:?},{:?},{}) sps={:?} pps={:?}",
                c.profile_indication,
                c.profile_compatibility,
                c.level_indication,
                c.length_size_minus_one,
                c.chroma_format,
                c.bit_depth_luma_minus8,
                c.bit_depth_chroma_minus8,
                c.sps_ext.len(),
                c.sps.iter().map(|x| x.get().len()).collect::<Vec<_>>(),
                c.pps.iter().map(|x| x.get().len()).collect::<Vec<_>>()
            )
        }
        Config::Hevc(b) => {
            let c = &b.config;
            format!(
                "hvcC ps={} t={} p={} compat={:08x} cons={:012x} l={} msi={} par={} ch={} bd=({},{}) fr={} cfr={} tl={} nest={} ls={} arrays={:?}",
                c.general_profile_space,
                u8::from(c.general_tier_flag),
                c.general_profile_idc,
                c.general_profile_compatibility_flags,
                c.general_constraint_indicator_flags,
                c.general_level_idc,
                c.min_spatial_segmentation_idc,
                c.parallelism_type,
                c.chroma_format_idc,
                c.bit_depth_luma_minus8,
                c.bit_depth_chroma_minus8,
                c.avg_frame_rate,
                c.constant_frame_rate,
                c.num_temporal_layers,
                u8::from(c.temporal_id_nested),
                c.length_size_minus_one,
                c.arrays
                    .iter()
                    .map(|a| (
                        a.nal_unit_type,
                        u8::from(a.array_completeness),
                        a.nalus.iter().map(|n| n.get().len()).collect::<Vec<_>>()
                    ))
                    .collect::<Vec<_>>()
            )
        }
        Config::Vvc(b) => {
            let c = &b.config;
            let ptl = c.ptl.as_ref().map(|p| {
                format!(
                    "(pi={} t={} l={} fo={} ml={} cons={})",
                    p.general_profile_idc,
                    u8::from(p.general_tier_flag),
                    p.general_level_idc,
                    u8::from(p.ptl_frame_only_constraint_flag),
                    u8::from(p.ptl_multilayer_enabled_flag),
                    hex(&p.general_constraint_info)
                )
            });
            format!(
                "vvcC ls={} ptl={} ols={} sub={} cfr={} ch={} bd={} w={} h={} fr={} {} arrays={:?}",
                c.length_size_minus_one,
                u8::from(c.ptl_present),
                c.ols_idx,
                c.num_sublayers,
                c.constant_frame_rate,
                c.chroma_format_idc,
                c.bit_depth_minus8,
                c.max_picture_width,
                c.max_picture_height,
                c.avg_frame_rate,
                ptl.unwrap_or_default(),
                c.arrays
                    .iter()
                    .map(|a| (
                        a.nal_unit_type,
                        u8::from(a.array_completeness),
                        a.nalus.iter().map(Vec::len).collect::<Vec<_>>()
                    ))
                    .collect::<Vec<_>>()
            )
        }
    }
}

const EXPECTED: &[(&str, &str)] = &[
    (
        "bento4-avc-base.mp4",
        "avc1 avcC p=66 c=c0 l=12 ls=3 ext=(None,None,None,0) sps=[25] pps=[5]",
    ),
    (
        "bento4-avc-high-inband.mp4",
        "avc1 avcC p=100 c=00 l=12 ls=3 ext=(Some(1),Some(0),Some(0),0) sps=[26] pps=[6]",
    ),
    (
        "bento4-avc-high.mp4",
        "avc1 avcC p=100 c=00 l=12 ls=3 ext=(Some(1),Some(0),Some(0),0) sps=[26] pps=[6]",
    ),
    (
        "bento4-avc-high10.mp4",
        "avc1 avcC p=110 c=00 l=12 ls=3 ext=(Some(1),Some(2),Some(2),0) sps=[26] pps=[6]",
    ),
    (
        "bento4-avc-high422.mp4",
        "avc1 avcC p=122 c=00 l=12 ls=3 ext=(Some(2),Some(2),Some(2),0) sps=[26] pps=[6]",
    ),
    (
        "bento4-avc-high444.mp4",
        "avc1 avcC p=244 c=00 l=12 ls=3 ext=(None,None,None,0) sps=[25] pps=[6]",
    ),
    (
        "bento4-hevc-422-10.mp4",
        "hvc1 hvcC ps=0 t=0 p=4 compat=08000000 cons=9d0800000000 l=60 msi=0 par=0 ch=2 bd=(0,0) fr=0 cfr=0 tl=0 nest=0 ls=3 arrays=[(32, 1, [23]), (33, 1, [42]), (34, 1, [7])]",
    ),
    (
        "bento4-hevc-444.mp4",
        "hvc1 hvcC ps=0 t=0 p=4 compat=08000000 cons=9e0800000000 l=60 msi=0 par=0 ch=3 bd=(0,0) fr=0 cfr=0 tl=0 nest=0 ls=3 arrays=[(32, 1, [23]), (33, 1, [41]), (34, 1, [8])]",
    ),
    (
        "bento4-hevc-main-inband.mp4",
        "hev1 hvcC ps=0 t=0 p=1 compat=60000000 cons=900000000000 l=60 msi=0 par=0 ch=1 bd=(0,0) fr=0 cfr=0 tl=0 nest=0 ls=3 arrays=[(32, 0, [24]), (33, 0, [43]), (34, 0, [7])]",
    ),
    (
        "bento4-hevc-main.mp4",
        "hvc1 hvcC ps=0 t=0 p=1 compat=60000000 cons=900000000000 l=60 msi=0 par=0 ch=1 bd=(0,0) fr=0 cfr=0 tl=0 nest=0 ls=3 arrays=[(32, 1, [24]), (33, 1, [43]), (34, 1, [7])]",
    ),
    (
        "bento4-hevc-main10.mp4",
        "hvc1 hvcC ps=0 t=0 p=2 compat=20000000 cons=900000000000 l=60 msi=0 par=0 ch=1 bd=(0,0) fr=0 cfr=0 tl=0 nest=0 ls=3 arrays=[(32, 1, [24]), (33, 1, [42]), (34, 1, [7])]",
    ),
    (
        "ffmpeg-avc-base.mp4",
        "avc1 avcC p=66 c=c0 l=12 ls=3 ext=(None,None,None,0) sps=[25] pps=[5]",
    ),
    (
        "ffmpeg-avc-high-companions.mp4",
        "avc1 avcC p=100 c=00 l=12 ls=3 ext=(Some(1),Some(0),Some(0),0) sps=[26] pps=[6]",
    ),
    (
        "ffmpeg-avc-high-inband.mp4",
        "avc3 avcC p=100 c=00 l=12 ls=3 ext=(Some(1),Some(0),Some(0),0) sps=[26] pps=[6]",
    ),
    (
        "ffmpeg-avc-high.mp4",
        "avc1 avcC p=100 c=00 l=12 ls=3 ext=(Some(1),Some(0),Some(0),0) sps=[26] pps=[6]",
    ),
    (
        "ffmpeg-avc-high10.mp4",
        "avc1 avcC p=110 c=00 l=12 ls=3 ext=(Some(1),Some(2),Some(2),0) sps=[26] pps=[6]",
    ),
    (
        "ffmpeg-avc-high422.mp4",
        "avc1 avcC p=122 c=00 l=12 ls=3 ext=(Some(2),Some(2),Some(2),0) sps=[26] pps=[6]",
    ),
    (
        "ffmpeg-avc-high444.mp4",
        "avc1 avcC p=244 c=00 l=12 ls=3 ext=(Some(3),Some(0),Some(0),0) sps=[25] pps=[6]",
    ),
    (
        "ffmpeg-hevc-422-10.mp4",
        "hev1 hvcC ps=0 t=0 p=4 compat=08000000 cons=9d0800000000 l=60 msi=0 par=0 ch=2 bd=(2,2) fr=0 cfr=0 tl=1 nest=1 ls=3 arrays=[(32, 0, [23]), (33, 0, [42]), (34, 0, [7])]",
    ),
    (
        "ffmpeg-hevc-444.mp4",
        "hev1 hvcC ps=0 t=0 p=4 compat=08000000 cons=9e0800000000 l=60 msi=0 par=0 ch=3 bd=(0,0) fr=0 cfr=0 tl=1 nest=1 ls=3 arrays=[(32, 0, [23]), (33, 0, [41]), (34, 0, [8])]",
    ),
    (
        "ffmpeg-hevc-main-companions.mp4",
        "hvc1 hvcC ps=0 t=0 p=1 compat=60000000 cons=900000000000 l=60 msi=0 par=0 ch=1 bd=(0,0) fr=0 cfr=0 tl=1 nest=1 ls=3 arrays=[(32, 1, [24]), (33, 1, [43]), (34, 1, [7])]",
    ),
    (
        "ffmpeg-hevc-main-inband.mp4",
        "hev1 hvcC ps=0 t=0 p=1 compat=60000000 cons=900000000000 l=60 msi=0 par=0 ch=1 bd=(0,0) fr=0 cfr=0 tl=1 nest=1 ls=3 arrays=[(32, 0, [24]), (33, 0, [43]), (34, 0, [7])]",
    ),
    (
        "ffmpeg-hevc-main.mp4",
        "hev1 hvcC ps=0 t=0 p=1 compat=60000000 cons=900000000000 l=60 msi=0 par=0 ch=1 bd=(0,0) fr=0 cfr=0 tl=1 nest=1 ls=3 arrays=[(32, 0, [24]), (33, 0, [43]), (34, 0, [7])]",
    ),
    (
        "ffmpeg-hevc-main10.mp4",
        "hev1 hvcC ps=0 t=0 p=2 compat=20000000 cons=900000000000 l=60 msi=0 par=0 ch=1 bd=(2,2) fr=0 cfr=0 tl=1 nest=1 ls=3 arrays=[(32, 0, [24]), (33, 0, [42]), (34, 0, [7])]",
    ),
    (
        "ffmpeg-vvc-main10-inband.mp4",
        "vvi1 vvcC ls=3 ptl=1 ols=0 sub=6 cfr=1 ch=1 bd=2 w=320 h=184 fr=0 (pi=1 t=0 l=32 fo=1 ml=0 cons=00) arrays=[(15, 0, [150]), (16, 0, [12])]",
    ),
    (
        "ffmpeg-vvc-main10.mp4",
        "vvc1 vvcC ls=3 ptl=1 ols=0 sub=6 cfr=1 ch=1 bd=2 w=320 h=184 fr=0 (pi=1 t=0 l=32 fo=1 ml=0 cons=00) arrays=[(15, 1, [150]), (16, 1, [12])]",
    ),
    (
        "gpac-avc-base.mp4",
        "avc1 avcC p=66 c=c0 l=12 ls=3 ext=(None,None,None,0) sps=[25] pps=[5]",
    ),
    (
        "gpac-avc-high-companions.mp4",
        "avc1 avcC p=100 c=00 l=12 ls=3 ext=(Some(1),Some(0),Some(0),0) sps=[26] pps=[6]",
    ),
    (
        "gpac-avc-high-inband.mp4",
        "avc3 avcC p=100 c=00 l=12 ls=3 ext=(Some(1),Some(0),Some(0),0) sps=[] pps=[]",
    ),
    (
        "gpac-avc-high-len2.mp4",
        "avc1 avcC p=100 c=00 l=12 ls=1 ext=(Some(1),Some(0),Some(0),0) sps=[26] pps=[6]",
    ),
    (
        "gpac-avc-high.mp4",
        "avc1 avcC p=100 c=00 l=12 ls=3 ext=(Some(1),Some(0),Some(0),0) sps=[26] pps=[6]",
    ),
    (
        "gpac-avc-high10.mp4",
        "avc1 avcC p=110 c=00 l=12 ls=3 ext=(Some(1),Some(2),Some(2),0) sps=[26] pps=[6]",
    ),
    (
        "gpac-avc-high422.mp4",
        "avc1 avcC p=122 c=00 l=12 ls=3 ext=(Some(2),Some(2),Some(2),0) sps=[26] pps=[6]",
    ),
    (
        "gpac-avc-high444.mp4",
        "avc1 avcC p=244 c=00 l=12 ls=3 ext=(Some(3),Some(0),Some(0),0) sps=[25] pps=[6]",
    ),
    (
        "gpac-hevc-422-10.mp4",
        "hvc1 hvcC ps=0 t=0 p=4 compat=08000000 cons=9d0800000000 l=60 msi=0 par=3 ch=2 bd=(2,2) fr=0 cfr=0 tl=1 nest=1 ls=3 arrays=[(32, 1, [23]), (33, 1, [42]), (34, 1, [7])]",
    ),
    (
        "gpac-hevc-444.mp4",
        "hvc1 hvcC ps=0 t=0 p=4 compat=08000000 cons=9e0800000000 l=60 msi=0 par=3 ch=3 bd=(0,0) fr=0 cfr=0 tl=1 nest=1 ls=3 arrays=[(32, 1, [23]), (33, 1, [41]), (34, 1, [8])]",
    ),
    (
        "gpac-hevc-main-companions.mp4",
        "hvc1 hvcC ps=0 t=0 p=1 compat=60000000 cons=900000000000 l=60 msi=0 par=3 ch=1 bd=(0,0) fr=0 cfr=0 tl=1 nest=1 ls=3 arrays=[(32, 1, [24]), (33, 1, [43]), (34, 1, [7])]",
    ),
    (
        "gpac-hevc-main-inband.mp4",
        "hev1 hvcC ps=0 t=0 p=1 compat=60000000 cons=900000000000 l=60 msi=0 par=3 ch=1 bd=(0,0) fr=0 cfr=0 tl=1 nest=1 ls=3 arrays=[]",
    ),
    (
        "gpac-hevc-main-len2.mp4",
        "hvc1 hvcC ps=0 t=0 p=1 compat=60000000 cons=900000000000 l=60 msi=0 par=3 ch=1 bd=(0,0) fr=0 cfr=0 tl=1 nest=1 ls=1 arrays=[(32, 1, [24]), (33, 1, [43]), (34, 1, [7])]",
    ),
    (
        "gpac-hevc-main.mp4",
        "hvc1 hvcC ps=0 t=0 p=1 compat=60000000 cons=900000000000 l=60 msi=0 par=3 ch=1 bd=(0,0) fr=0 cfr=0 tl=1 nest=1 ls=3 arrays=[(32, 1, [24]), (33, 1, [43]), (34, 1, [7])]",
    ),
    (
        "gpac-hevc-main10.mp4",
        "hvc1 hvcC ps=0 t=0 p=2 compat=20000000 cons=900000000000 l=60 msi=0 par=3 ch=1 bd=(2,2) fr=0 cfr=0 tl=1 nest=1 ls=3 arrays=[(32, 1, [24]), (33, 1, [42]), (34, 1, [7])]",
    ),
    (
        "gpac-vvc-main10-inband.mp4",
        "vvi1 vvcC ls=3 ptl=1 ols=0 sub=6 cfr=1 ch=1 bd=2 w=320 h=180 fr=0 (pi=1 t=0 l=32 fo=1 ml=0 cons=000000000000000000000000) arrays=[]",
    ),
    (
        "gpac-vvc-main10-len2.mp4",
        "vvc1 vvcC ls=1 ptl=1 ols=0 sub=6 cfr=1 ch=1 bd=2 w=320 h=180 fr=0 (pi=1 t=0 l=32 fo=1 ml=0 cons=000000000000000000000000) arrays=[(15, 1, [150]), (16, 1, [11])]",
    ),
    (
        "gpac-vvc-main10.mp4",
        "vvc1 vvcC ls=3 ptl=1 ols=0 sub=6 cfr=1 ch=1 bd=2 w=320 h=180 fr=0 (pi=1 t=0 l=32 fo=1 ml=0 cons=000000000000000000000000) arrays=[(15, 1, [150]), (16, 1, [11])]",
    ),
];

#[test]
fn every_fixture_writes_back_byte_for_byte_and_keeps_its_recorded_fields() {
    let mut mismatches = Vec::new();
    for name in names() {
        let path = format!("{DIR}/{name}");
        let data = test_fixtures::read(&path);
        let (config, raw) = config_of(&data, &path);
        assert_eq!(config.bytes(), raw, "{name}: {:?} box", config.code());
        let entry_code: [u8; 4] = {
            let mut found = Vec::new();
            for code in [b"avc1", b"avc3", b"hvc1", b"hev1", b"vvc1", b"vvi1"] {
                find(&data, code, &mut found);
                if let Some(entry) = found.first() {
                    let variant = sample_entry_variant(entry).expect("typed entry");
                    assert_eq!(rewrite(&variant), *entry, "{name}: {code:?} entry");
                    break;
                }
            }
            assert!(!found.is_empty(), "{name}: no sample entry");
            let entry = &found[0];
            [entry[4], entry[5], entry[6], entry[7]]
        };
        let line = format!(
            "{} {}",
            String::from_utf8_lossy(&entry_code),
            summary(&config)
        );
        match EXPECTED.iter().find(|(n, _)| *n == name) {
            Some((_, expected)) if *expected == line => {}
            other => mismatches.push(format!("{name}: {line}\n   expected {other:?}")),
        }
    }
    assert!(
        mismatches.is_empty(),
        "{} fixtures differ:\n{}",
        mismatches.len(),
        mismatches.join("\n")
    );
}

fn scratch_dir() -> PathBuf {
    let mut dir = std::env::current_exe().expect("test binary path");
    dir.pop();
    dir.push("isobmff-nal-video-evidence");
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

fn run(command: &mut Command, who: &str) -> String {
    match test_fixtures::process::output_bounded(command, TOOL_DEADLINE) {
        Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout).into_owned(),
        Ok(out) => panic!("{who} failed: {}", String::from_utf8_lossy(&out.stderr)),
        Err(e) => panic!("{who} could not run: {e}"),
    }
}

fn gpac_dump(file: &Path) -> String {
    let mut command = Command::new(test_fixtures::process::tool("MP4Box"));
    command.arg("-diso").arg(file);
    let _ = run(&mut command, "MP4Box -diso");
    let stem = file
        .file_stem()
        .expect("stem")
        .to_string_lossy()
        .into_owned();
    let xml = file.with_file_name(format!("{stem}_info.xml"));
    let text = std::fs::read_to_string(&xml).expect("MP4Box dump");
    let _ = std::fs::remove_file(&xml);
    text
}

fn element<'a>(xml: &'a str, name: &str) -> Option<&'a str> {
    let start = xml.find(&format!("<{name} "))?;
    let end = start + xml[start..].find('>')?;
    Some(&xml[start..end])
}

fn attr(element: &str, key: &str) -> Option<String> {
    let needle = format!(" {key}=\"");
    let from = element.find(&needle)? + needle.len();
    let len = element[from..].find('"')?;
    Some(element[from..from + len].to_owned())
}

fn gpac_arrays(xml: &str, record: &str) -> Vec<(u8, bool, Vec<String>)> {
    let start = xml.find(&format!("<{record} ")).expect("record");
    let end = start
        + xml[start..]
            .find(&format!("</{record}>"))
            .expect("record end");
    let mut arrays = Vec::new();
    for line in xml[start..end].lines() {
        if let Some(ty) = attr(line, "nalu_type") {
            arrays.push((
                ty.parse().expect("nalu_type"),
                attr(line, "complete_set").as_deref() == Some("1"),
                Vec::new(),
            ));
        } else if line.contains("<ParameterSet ") {
            let content = attr(line, "content").expect("content");
            let payload = content
                .rsplit(',')
                .next()
                .expect("data url payload")
                .to_owned();
            arrays.last_mut().expect("array").2.push(payload);
        }
    }
    arrays
}

fn gpac_chroma(format: usize) -> &'static str {
    ["YUV 4:0:0", "YUV 4:2:0", "YUV 4:2:2", "YUV 4:4:4"][format]
}

fn check_against_gpac(name: &str, config: &Config, xml: &str) {
    match config {
        Config::Avc(b) => {
            let c = &b.config;
            let e = element(xml, "AVCDecoderConfigurationRecord").expect("GPAC avc record");
            assert_eq!(
                attr(e, "AVCProfileIndication").unwrap(),
                c.profile_indication.to_string(),
                "{name}"
            );
            assert_eq!(
                attr(e, "profile_compatibility").unwrap(),
                c.profile_compatibility.to_string(),
                "{name}"
            );
            assert_eq!(
                attr(e, "AVCLevelIndication").unwrap(),
                c.level_indication.to_string(),
                "{name}"
            );
            assert_eq!(
                attr(e, "nal_unit_size").unwrap(),
                (c.length_size_minus_one + 1).to_string(),
                "{name}"
            );
            if let (Some(chroma), Some(luma), Some(chroma_depth)) = (
                c.chroma_format,
                c.bit_depth_luma_minus8,
                c.bit_depth_chroma_minus8,
            ) {
                assert_eq!(
                    attr(e, "chroma_format").unwrap(),
                    gpac_chroma(usize::from(chroma)),
                    "{name}"
                );
                assert_eq!(
                    attr(e, "luma_bit_depth").unwrap(),
                    (luma + 8).to_string(),
                    "{name}"
                );
                assert_eq!(
                    attr(e, "chroma_bit_depth").unwrap(),
                    (chroma_depth + 8).to_string(),
                    "{name}"
                );
            }
            let sps: Vec<String> = c.sps.iter().map(|s| hex(s.get())).collect();
            let pps: Vec<String> = c.pps.iter().map(|s| hex(s.get())).collect();
            let theirs = |tag: &str| -> Vec<String> {
                xml.lines()
                    .filter(|l| l.contains(&format!("<{tag} ")))
                    .map(|l| {
                        attr(l, "content")
                            .unwrap()
                            .rsplit(',')
                            .next()
                            .unwrap()
                            .to_owned()
                    })
                    .collect()
            };
            assert_eq!(theirs("SequenceParameterSet"), sps, "{name}: SPS bytes");
            assert_eq!(theirs("PictureParameterSet"), pps, "{name}: PPS bytes");
        }
        Config::Hevc(b) => {
            let c = &b.config;
            let e = element(xml, "HEVCDecoderConfigurationRecord").expect("GPAC hevc record");
            let get = |k: &str| attr(e, k).unwrap_or_else(|| panic!("{name}: {k}"));
            assert_eq!(
                get("profile_space"),
                c.general_profile_space.to_string(),
                "{name}"
            );
            assert_eq!(
                get("tier_flag"),
                u8::from(c.general_tier_flag).to_string(),
                "{name}"
            );
            assert_eq!(
                get("profile_idc"),
                c.general_profile_idc.to_string(),
                "{name}"
            );
            assert_eq!(
                get("general_profile_compatibility_flags"),
                format!("{:x}", c.general_profile_compatibility_flags),
                "{name}"
            );
            let constraint = c.general_constraint_indicator_flags;
            let flag = |bit: u32| (constraint >> bit) & 1;
            assert_eq!(
                get("progressive_source_flag"),
                flag(47).to_string(),
                "{name}"
            );
            assert_eq!(
                get("interlaced_source_flag"),
                flag(46).to_string(),
                "{name}"
            );
            assert_eq!(
                get("non_packed_constraint_flag"),
                flag(45).to_string(),
                "{name}"
            );
            assert_eq!(
                get("frame_only_constraint_flag"),
                flag(44).to_string(),
                "{name}"
            );
            assert_eq!(
                get("constraint_indicator_flags"),
                format!("{:x}", constraint & ((1 << 44) - 1)),
                "{name}"
            );
            assert_eq!(get("level_idc"), c.general_level_idc.to_string(), "{name}");
            assert_eq!(
                get("min_spatial_segmentation_idc"),
                c.min_spatial_segmentation_idc.to_string(),
                "{name}"
            );
            assert_eq!(
                get("parallelismType"),
                c.parallelism_type.to_string(),
                "{name}"
            );
            assert_eq!(
                get("chroma_format"),
                gpac_chroma(usize::from(c.chroma_format_idc)),
                "{name}"
            );
            assert_eq!(
                get("luma_bit_depth"),
                (c.bit_depth_luma_minus8 + 8).to_string(),
                "{name}"
            );
            assert_eq!(
                get("chroma_bit_depth"),
                (c.bit_depth_chroma_minus8 + 8).to_string(),
                "{name}"
            );
            assert_eq!(get("avgFrameRate"), c.avg_frame_rate.to_string(), "{name}");
            assert_eq!(
                get("constantFrameRate"),
                c.constant_frame_rate.to_string(),
                "{name}"
            );
            assert_eq!(
                get("numTemporalLayers"),
                c.num_temporal_layers.to_string(),
                "{name}"
            );
            assert_eq!(
                get("temporalIdNested"),
                u8::from(c.temporal_id_nested).to_string(),
                "{name}"
            );
            assert_eq!(
                get("nal_unit_size"),
                (c.length_size_minus_one + 1).to_string(),
                "{name}"
            );
            let ours: Vec<(u8, bool, Vec<String>)> = c
                .arrays
                .iter()
                .map(|a| {
                    (
                        a.nal_unit_type,
                        a.array_completeness,
                        a.nalus.iter().map(|n| hex(n.get())).collect(),
                    )
                })
                .collect();
            let theirs = if c.arrays.is_empty() {
                Vec::new()
            } else {
                gpac_arrays(xml, "HEVCDecoderConfigurationRecord")
            };
            assert_eq!(theirs, ours, "{name}: NAL arrays");
        }
        Config::Vvc(b) => {
            let c = &b.config;
            let e = element(xml, "VVCDecoderConfigurationRecord").expect("GPAC vvc record");
            let get = |k: &str| attr(e, k).unwrap_or_else(|| panic!("{name}: {k}"));
            let ptl = c.ptl.as_ref().expect("fixtures carry the PTL record");
            assert_eq!(
                get("nal_unit_size"),
                (c.length_size_minus_one + 1).to_string(),
                "{name}"
            );
            assert_eq!(
                get("chroma_format"),
                gpac_chroma(usize::from(c.chroma_format_idc)),
                "{name}"
            );
            assert_eq!(
                get("chroma_bit_depth"),
                (c.bit_depth_minus8 + 8).to_string(),
                "{name}"
            );
            assert_eq!(get("avgFrameRate"), c.avg_frame_rate.to_string(), "{name}");
            assert_eq!(
                get("constantFrameRate"),
                c.constant_frame_rate.to_string(),
                "{name}"
            );
            assert_eq!(
                get("numTemporalLayers"),
                c.num_sublayers.to_string(),
                "{name}"
            );
            assert_eq!(get("maxWidth"), c.max_picture_width.to_string(), "{name}");
            assert_eq!(get("maxHeight"), c.max_picture_height.to_string(), "{name}");
            assert_eq!(
                get("general_profile_idc"),
                ptl.general_profile_idc.to_string(),
                "{name}"
            );
            assert_eq!(
                get("general_tier_flag"),
                u8::from(ptl.general_tier_flag).to_string(),
                "{name}"
            );
            assert_eq!(
                get("general_level_idc"),
                ptl.general_level_idc.to_string(),
                "{name}"
            );
            assert_eq!(
                get("general_constraint_info"),
                format!("0x{}", hex(&ptl.general_constraint_info).to_lowercase()),
                "{name}"
            );
            let ours: Vec<(u8, bool, Vec<String>)> = c
                .arrays
                .iter()
                .map(|a| {
                    (
                        a.nal_unit_type,
                        a.array_completeness,
                        a.nalus.iter().map(|n| hex(n)).collect(),
                    )
                })
                .collect();
            let theirs = if c.arrays.is_empty() {
                Vec::new()
            } else {
                gpac_arrays(xml, "VVCDecoderConfigurationRecord")
            };
            assert_eq!(theirs, ours, "{name}: NAL arrays");
        }
    }
}

#[test]
fn gpac_reads_every_fixture_as_we_do() {
    if !test_fixtures::process::require_tool("MP4Box", "-version", "REQUIRE_MP4BOX") {
        return;
    }
    let dir = scratch_dir();
    for name in names() {
        let data = test_fixtures::read(&format!("{DIR}/{name}"));
        let (config, _) = config_of(&data, &name);
        let copy = dir.join(&name);
        std::fs::write(&copy, &data).expect("copy");
        let xml = gpac_dump(&copy);
        let _ = std::fs::remove_file(&copy);
        check_against_gpac(&name, &config, &xml);
        println!("ORACLE gpac {name}: agrees");
    }
}

fn bento4_config(file: &Path, code: &str) -> Option<Value> {
    let mut command = Command::new(test_fixtures::process::tool("mp4dump"));
    command.args(["--format", "json"]).arg(file);
    let json: Value = serde_json::from_str(&run(&mut command, "mp4dump")).expect("mp4dump json");
    fn walk(node: &Value, code: &str) -> Option<Value> {
        for child in node.as_array()? {
            if child["name"] == code {
                return Some(child.clone());
            }
            if let Some(found) = walk(&child["children"], code) {
                return Some(found);
            }
        }
        None
    }
    walk(&json, code)
}

fn int(value: &Value, key: &str) -> i64 {
    value[key]
        .as_i64()
        .unwrap_or_else(|| panic!("mp4dump: {key} in {value}"))
}

fn avc_profile(value: &Value) -> i64 {
    match &value["Profile"] {
        Value::Number(n) => n.as_i64().expect("profile number"),
        Value::String(name) => match name.as_str() {
            "Baseline" => 66,
            "Main" => 77,
            "Extended" => 88,
            "High" => 100,
            "High 10" => 110,
            "High 4:2:2" => 122,
            "High 4:4:4" => 244,
            other => panic!("mp4dump names AVC profile {other:?}"),
        },
        other => panic!("mp4dump Profile {other}"),
    }
}

#[test]
fn bento4_reads_the_avc_and_hevc_fixtures_as_we_do() {
    if !test_fixtures::process::require_tool_lenient("mp4dump", "--help", "REQUIRE_MP4DUMP") {
        return;
    }
    for name in names() {
        let path = test_fixtures::path(&format!("{DIR}/{name}"));
        let data = test_fixtures::read(&format!("{DIR}/{name}"));
        let (config, _) = config_of(&data, &name);
        match &config {
            Config::Avc(b) => {
                let c = &b.config;
                let theirs = bento4_config(&path, "avcC").expect("avcC");
                assert_eq!(
                    avc_profile(&theirs),
                    i64::from(c.profile_indication),
                    "{name}"
                );
                assert_eq!(
                    int(&theirs, "Profile Compatibility"),
                    i64::from(c.profile_compatibility),
                    "{name}"
                );
                assert_eq!(
                    int(&theirs, "Level"),
                    i64::from(c.level_indication),
                    "{name}"
                );
                assert_eq!(
                    int(&theirs, "NALU Length Size"),
                    i64::from(c.length_size_minus_one) + 1,
                    "{name}"
                );
            }
            Config::Hevc(b) => {
                let c = &b.config;
                let theirs = bento4_config(&path, "hvcC").expect("hvcC");
                let pairs: [(&str, i64); 13] = [
                    ("Profile Space", i64::from(c.general_profile_space)),
                    ("Tier", i64::from(c.general_tier_flag)),
                    (
                        "Profile Compatibility",
                        i64::from(c.general_profile_compatibility_flags),
                    ),
                    (
                        "Constraint",
                        i64::try_from(c.general_constraint_indicator_flags).expect("48 bits"),
                    ),
                    ("Level", i64::from(c.general_level_idc)),
                    (
                        "Min Spatial Segmentation",
                        i64::from(c.min_spatial_segmentation_idc),
                    ),
                    ("Parallelism Type", i64::from(c.parallelism_type)),
                    ("Chroma Format", i64::from(c.chroma_format_idc)),
                    ("Chroma Depth", i64::from(c.bit_depth_chroma_minus8) + 8),
                    ("Luma Depth", i64::from(c.bit_depth_luma_minus8) + 8),
                    ("Average Frame Rate", i64::from(c.avg_frame_rate)),
                    ("Constant Frame Rate", i64::from(c.constant_frame_rate)),
                    ("NALU Length Size", i64::from(c.length_size_minus_one) + 1),
                ];
                for (key, expected) in pairs {
                    assert_eq!(int(&theirs, key), expected, "{name}: {key}");
                }
                assert_eq!(
                    int(&theirs, "Number Of Temporal Layers"),
                    i64::from(c.num_temporal_layers),
                    "{name}"
                );
                assert_eq!(
                    int(&theirs, "Temporal Id Nested"),
                    i64::from(c.temporal_id_nested),
                    "{name}"
                );
            }
            Config::Vvc(_) => {
                let theirs = bento4_config(&path, "vvcC");
                assert!(
                    theirs.as_ref().is_none_or(|v| v.get("Profile").is_none()),
                    "{name}: Bento4 now types vvcC; compare it here"
                );
            }
        }
        println!("ORACLE bento4 {name}: agrees");
    }
}

fn splice_same_size(data: &[u8], old: &[u8], new: &[u8]) -> Vec<u8> {
    assert_eq!(
        old.len(),
        new.len(),
        "a one-field change keeps the box size"
    );
    let at = data
        .windows(old.len())
        .position(|w| w == old)
        .expect("configuration box in file");
    let mut out = data.to_vec();
    out[at..at + new.len()].copy_from_slice(new);
    out
}

struct Change {
    label: &'static str,
    apply: fn(&mut Config),
    gpac: &'static [(&'static str, &'static str, &'static str)],
    bento4: &'static [(&'static str, i64)],
}

macro_rules! avc {
    ($c:ident, $body:expr) => {
        |config: &mut Config| {
            if let Config::Avc($c) = config {
                $body
            }
        }
    };
}
macro_rules! hevc {
    ($c:ident, $body:expr) => {
        |config: &mut Config| {
            if let Config::Hevc($c) = config {
                $body
            }
        }
    };
}
macro_rules! vvc {
    ($c:ident, $body:expr) => {
        |config: &mut Config| {
            if let Config::Vvc($c) = config {
                $body
            }
        }
    };
}

const AVC_CHANGES: &[Change] = &[
    Change {
        label: "level 40",
        apply: avc!(b, b.config.level_indication = 40),
        gpac: &[("AVCDecoderConfigurationRecord", "AVCLevelIndication", "40")],
        bento4: &[("Level", 40)],
    },
    Change {
        label: "profile_compatibility 0x0c",
        apply: avc!(b, b.config.profile_compatibility = 0x0c),
        gpac: &[(
            "AVCDecoderConfigurationRecord",
            "profile_compatibility",
            "12",
        )],
        bento4: &[("Profile Compatibility", 12)],
    },
    Change {
        label: "two-byte NAL lengths",
        apply: avc!(b, b.config.length_size_minus_one = LENGTH_SIZE_TWO_BYTES),
        gpac: &[("AVCDecoderConfigurationRecord", "nal_unit_size", "2")],
        bento4: &[("NALU Length Size", 2)],
    },
    Change {
        label: "one-byte NAL lengths",
        apply: avc!(b, b.config.length_size_minus_one = LENGTH_SIZE_ONE_BYTE),
        gpac: &[("AVCDecoderConfigurationRecord", "nal_unit_size", "1")],
        bento4: &[("NALU Length Size", 1)],
    },
    Change {
        label: "chroma 4:2:2, luma 11, chroma 12 bits",
        apply: avc!(b, {
            b.config.chroma_format = Some(2);
            b.config.bit_depth_luma_minus8 = Some(3);
            b.config.bit_depth_chroma_minus8 = Some(4);
        }),
        gpac: &[
            (
                "AVCDecoderConfigurationRecord",
                "chroma_format",
                "YUV 4:2:2",
            ),
            ("AVCDecoderConfigurationRecord", "luma_bit_depth", "11"),
            ("AVCDecoderConfigurationRecord", "chroma_bit_depth", "12"),
        ],
        bento4: &[],
    },
];

const HEVC_CHANGES: &[Change] = &[
    Change {
        label: "tier, profile, level",
        apply: hevc!(b, {
            b.config.general_tier_flag = true;
            b.config.general_profile_idc = 3;
            b.config.general_level_idc = 93;
        }),
        gpac: &[
            ("HEVCDecoderConfigurationRecord", "tier_flag", "1"),
            ("HEVCDecoderConfigurationRecord", "profile_idc", "3"),
            ("HEVCDecoderConfigurationRecord", "level_idc", "93"),
        ],
        bento4: &[("Tier", 1), ("Level", 93)],
    },
    Change {
        label: "compatibility and constraint flags",
        apply: hevc!(b, {
            b.config.general_profile_compatibility_flags = 0x7000_0001;
            b.config.general_constraint_indicator_flags = 0xB000_0000_0123;
        }),
        gpac: &[
            (
                "HEVCDecoderConfigurationRecord",
                "general_profile_compatibility_flags",
                "70000001",
            ),
            (
                "HEVCDecoderConfigurationRecord",
                "progressive_source_flag",
                "1",
            ),
            (
                "HEVCDecoderConfigurationRecord",
                "interlaced_source_flag",
                "0",
            ),
            (
                "HEVCDecoderConfigurationRecord",
                "non_packed_constraint_flag",
                "1",
            ),
            (
                "HEVCDecoderConfigurationRecord",
                "frame_only_constraint_flag",
                "1",
            ),
            (
                "HEVCDecoderConfigurationRecord",
                "constraint_indicator_flags",
                "123",
            ),
        ],
        bento4: &[
            ("Profile Compatibility", 0x7000_0001),
            ("Constraint", 0xB000_0000_0123),
        ],
    },
    Change {
        label: "spatial segmentation and parallelism",
        apply: hevc!(b, {
            b.config.min_spatial_segmentation_idc = 0x123;
            b.config.parallelism_type = 2;
        }),
        gpac: &[
            (
                "HEVCDecoderConfigurationRecord",
                "min_spatial_segmentation_idc",
                "291",
            ),
            ("HEVCDecoderConfigurationRecord", "parallelismType", "2"),
        ],
        bento4: &[("Min Spatial Segmentation", 291), ("Parallelism Type", 2)],
    },
    Change {
        label: "chroma, depths, frame rate, layers, nesting",
        apply: hevc!(b, {
            b.config.chroma_format_idc = 3;
            b.config.bit_depth_luma_minus8 = 4;
            b.config.bit_depth_chroma_minus8 = 3;
            b.config.avg_frame_rate = 0x1234;
            b.config.constant_frame_rate = 2;
            b.config.num_temporal_layers = 3;
            b.config.temporal_id_nested = false;
        }),
        gpac: &[
            (
                "HEVCDecoderConfigurationRecord",
                "chroma_format",
                "YUV 4:4:4",
            ),
            ("HEVCDecoderConfigurationRecord", "luma_bit_depth", "12"),
            ("HEVCDecoderConfigurationRecord", "chroma_bit_depth", "11"),
            ("HEVCDecoderConfigurationRecord", "avgFrameRate", "4660"),
            ("HEVCDecoderConfigurationRecord", "constantFrameRate", "2"),
            ("HEVCDecoderConfigurationRecord", "numTemporalLayers", "3"),
            ("HEVCDecoderConfigurationRecord", "temporalIdNested", "0"),
        ],
        bento4: &[
            ("Chroma Format", 3),
            ("Luma Depth", 12),
            ("Chroma Depth", 11),
            ("Average Frame Rate", 4660),
            ("Constant Frame Rate", 2),
            ("Number Of Temporal Layers", 3),
            ("Temporal Id Nested", 0),
        ],
    },
    Change {
        label: "two-byte NAL lengths",
        apply: hevc!(b, b.config.length_size_minus_one = LENGTH_SIZE_TWO_BYTES),
        gpac: &[("HEVCDecoderConfigurationRecord", "nal_unit_size", "2")],
        bento4: &[("NALU Length Size", 2)],
    },
];

const VVC_CHANGES: &[Change] = &[
    Change {
        label: "two-byte NAL lengths",
        apply: vvc!(b, b.config.length_size_minus_one = LENGTH_SIZE_TWO_BYTES),
        gpac: &[("VVCDecoderConfigurationRecord", "nal_unit_size", "2")],
        bento4: &[],
    },
    Change {
        label: "frame rate, chroma, depth, picture size",
        apply: vvc!(b, {
            b.config.constant_frame_rate = 2;
            b.config.chroma_format_idc = 2;
            b.config.bit_depth_minus8 = 4;
            b.config.max_picture_width = 1920;
            b.config.max_picture_height = 1080;
            b.config.avg_frame_rate = 60;
        }),
        gpac: &[
            ("VVCDecoderConfigurationRecord", "constantFrameRate", "2"),
            (
                "VVCDecoderConfigurationRecord",
                "chroma_format",
                "YUV 4:2:2",
            ),
            ("VVCDecoderConfigurationRecord", "chroma_bit_depth", "12"),
            ("VVCDecoderConfigurationRecord", "maxWidth", "1920"),
            ("VVCDecoderConfigurationRecord", "maxHeight", "1080"),
            ("VVCDecoderConfigurationRecord", "avgFrameRate", "60"),
        ],
        bento4: &[],
    },
    Change {
        label: "profile, tier, level",
        apply: vvc!(b, {
            if let Some(ptl) = b.config.ptl.as_mut() {
                ptl.general_profile_idc = 17;
                ptl.general_tier_flag = true;
                ptl.general_level_idc = 51;
            }
        }),
        gpac: &[
            ("VVCDecoderConfigurationRecord", "general_profile_idc", "17"),
            ("VVCDecoderConfigurationRecord", "general_tier_flag", "1"),
            ("VVCDecoderConfigurationRecord", "general_level_idc", "51"),
        ],
        bento4: &[],
    },
];

fn changed_file(name: &str, change: &Change, dir: &Path) -> (PathBuf, Config) {
    let data = test_fixtures::read(&format!("{DIR}/{name}"));
    let (mut config, raw) = config_of(&data, name);
    (change.apply)(&mut config);
    let written = config.bytes();
    let file = dir.join(format!("{name}-changed.mp4"));
    std::fs::write(&file, splice_same_size(&data, &raw, &written)).expect("write");
    (file, config)
}

fn reverse_leg(name: &str, changes: &[Change], check_bento4: bool) {
    let dir = scratch_dir();
    for change in changes {
        let (file, written) = changed_file(name, change, &dir);
        let reparsed = {
            let data = std::fs::read(&file).expect("read back");
            config_of(&data, name).0
        };
        assert_eq!(
            reparsed.bytes(),
            written.bytes(),
            "{name}: {}",
            change.label
        );
        let xml = gpac_dump(&file);
        for (element_name, key, expected) in change.gpac {
            let e = element(&xml, element_name).expect("GPAC element");
            assert_eq!(
                attr(e, key).as_deref(),
                Some(*expected),
                "{name} / {}: GPAC reads {key}",
                change.label
            );
        }
        if check_bento4 && !change.bento4.is_empty() {
            let code = std::str::from_utf8(written.code()).expect("code");
            let theirs = bento4_config(&file, code).expect("Bento4 config box");
            for (key, expected) in change.bento4 {
                assert_eq!(
                    int(&theirs, key),
                    *expected,
                    "{name} / {}: Bento4 reads {key}",
                    change.label
                );
            }
        }
        let _ = std::fs::remove_file(&file);
        println!("ORACLE reverse {name} / {}: read back", change.label);
    }
}

#[test]
fn tools_read_back_each_avc_field_we_change() {
    if !test_fixtures::process::require_tool("MP4Box", "-version", "REQUIRE_MP4BOX")
        || !test_fixtures::process::require_tool_lenient("mp4dump", "--help", "REQUIRE_MP4DUMP")
    {
        return;
    }
    reverse_leg("ffmpeg-avc-high10.mp4", AVC_CHANGES, true);
}

#[test]
fn tools_read_back_each_hevc_field_we_change() {
    if !test_fixtures::process::require_tool("MP4Box", "-version", "REQUIRE_MP4BOX")
        || !test_fixtures::process::require_tool_lenient("mp4dump", "--help", "REQUIRE_MP4DUMP")
    {
        return;
    }
    reverse_leg("ffmpeg-hevc-main10.mp4", HEVC_CHANGES, true);
}

#[test]
fn gpac_reads_back_each_vvc_field_we_change() {
    if !test_fixtures::process::require_tool("MP4Box", "-version", "REQUIRE_MP4BOX") {
        return;
    }
    reverse_leg("ffmpeg-vvc-main10.mp4", VVC_CHANGES, false);
}

const CONFORMANCE_VVC_DIR: &str = "data/file_features/under_consideration/vvc";

#[test]
fn the_conformance_suites_vvc_files_carry_the_record_its_own_dump_describes() {
    let Some(root) = test_fixtures::conformance("isobmff nal_video_evidence") else {
        return;
    };
    let dir = root.join(CONFORMANCE_VVC_DIR);
    let mut checked = 0usize;
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .expect("vvc dir")
        .map(|e| e.expect("entry").path())
        .filter(|p| p.extension().is_some_and(|e| e == "mp4"))
        .filter(|p| !crate::mpeg_conformance::is_excluded(&root, p))
        .collect();
    files.sort();
    for file in files {
        let stem = file
            .file_stem()
            .expect("stem")
            .to_string_lossy()
            .into_owned();
        let dump: Value = serde_json::from_str(
            &std::fs::read_to_string(dir.join(format!("{stem}_gpac.json"))).expect("suite dump"),
        )
        .expect("dump json");
        let theirs = records(&dump);
        let data = std::fs::read(&file).expect("file");
        let mut found = Vec::new();
        find(&data, b"vvcC", &mut found);
        assert_eq!(found.len(), theirs.len(), "{stem}: vvcC count");
        for (raw, dumped) in found.iter().zip(&theirs) {
            let parsed = VvcConfigurationBox::parse_body(&raw[HEADER_LEN..]).expect("vvcC");
            assert_eq!(&rewrite(&parsed), raw, "{stem}");
            let c = &parsed.config;
            let ptl = c.ptl.as_ref().expect("PTL record");
            let get = |k: &str| {
                dumped[format!("@{k}")]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned()
            };
            assert_eq!(
                get("nal_unit_size"),
                (c.length_size_minus_one + 1).to_string(),
                "{stem}"
            );
            assert_eq!(
                get("chroma_bit_depth"),
                (c.bit_depth_minus8 + 8).to_string(),
                "{stem}"
            );
            assert_eq!(get("avgFrameRate"), c.avg_frame_rate.to_string(), "{stem}");
            assert_eq!(
                get("constantFrameRate"),
                c.constant_frame_rate.to_string(),
                "{stem}"
            );
            assert_eq!(
                get("numTemporalLayers"),
                c.num_sublayers.to_string(),
                "{stem}"
            );
            assert_eq!(get("maxWidth"), c.max_picture_width.to_string(), "{stem}");
            assert_eq!(get("maxHeight"), c.max_picture_height.to_string(), "{stem}");
            assert_eq!(
                get("general_profile_idc"),
                ptl.general_profile_idc.to_string(),
                "{stem}"
            );
            assert_eq!(
                get("general_level_idc"),
                ptl.general_level_idc.to_string(),
                "{stem}"
            );
            checked += 1;
        }
    }
    assert!(
        checked >= 8,
        "only {checked} conformance vvcC records checked"
    );
}

fn records(dump: &Value) -> Vec<Value> {
    fn walk(node: &Value, out: &mut Vec<Value>) {
        match node {
            Value::Object(map) => {
                for (key, value) in map {
                    if key == "VVCDecoderConfigurationRecord" {
                        match value {
                            Value::Array(items) => out.extend(items.iter().cloned()),
                            other => out.push(other.clone()),
                        }
                    } else {
                        walk(value, out);
                    }
                }
            }
            Value::Array(items) => items.iter().for_each(|v| walk(v, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(dump, &mut out);
    out
}
