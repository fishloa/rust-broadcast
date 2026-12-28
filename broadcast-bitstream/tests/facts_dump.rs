//! Dumps the public facts of every H.264 and H.266 SPS of the corpus, one
//! line per (file, NAL), for a line-by-line comparison across two builds of
//! this crate. Not part of the default suite: run with
//! `FACTS_DUMP_OUT=<path> cargo test -- --ignored --nocapture facts_dump`.

#![cfg(all(feature = "h264", feature = "vvc"))]

use std::io::Write;
use std::path::{Path, PathBuf};

use broadcast_bitstream::annexb::{annexb_from_nals, iter_annexb_nals, iter_length_prefixed_nals};
use broadcast_bitstream::nal::NalCodec;
use broadcast_bitstream::sps::{
    decode_avc_display_facts, decode_avc_reorder_depth, decode_avc_slice_sps, decode_avc_sps,
    decode_avc_vui_timing, decode_vvc_sps,
};

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            let name = e.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.') || name == "target" || name == "private" {
                continue;
            }
            walk(&p, out);
        } else if p.is_file() {
            let ext = p
                .extension()
                .map(|e| e.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();
            if matches!(
                ext.as_str(),
                "ts" | "m2ts"
                    | "mp4"
                    | "m4s"
                    | "mkv"
                    | "webm"
                    | "mov"
                    | "264"
                    | "h264"
                    | "265"
                    | "hevc"
                    | "266"
                    | "vvc"
                    | "hvc"
                    | "m4v"
                    | "3gp"
                    | "flv"
                    | "ps"
                    | "mpeg"
                    | "mpg"
            ) {
                out.push(p);
            }
        }
    }
}

fn find_box_body<'a>(data: &'a [u8], four_cc: &[u8; 4]) -> Option<&'a [u8]> {
    let pos = data.windows(4).position(|w| w == four_cc)?;
    let start = pos.checked_sub(4)?;
    let size = u32::from_be_bytes(data[start..start + 4].try_into().ok()?) as usize;
    if size < 8 || start + size > data.len() {
        return None;
    }
    Some(&data[start + 8..start + size])
}

fn sps_nals(codec: NalCodec, path: &Path) -> Vec<Vec<u8>> {
    let Ok(bytes) = std::fs::read(path) else {
        return Vec::new();
    };
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let mut out = Vec::new();
    let mut annexb: Vec<u8> = Vec::new();
    match ext.as_str() {
        "ts" | "m2ts" => {
            if let Ok(media) = test_harness::collect::media_from_ts(&bytes) {
                for tr in &media.tracks {
                    for s in &tr.samples {
                        if let Ok(nals) = iter_length_prefixed_nals(&s.data) {
                            annexb.extend_from_slice(&annexb_from_nals(nals));
                        }
                    }
                }
            }
        }
        "mp4" | "m4s" | "mov" | "3gp" => {
            if let Ok(media) = test_harness::collect::media_from_mp4(
                &bytes,
                test_harness::collect::CollectMode::Seekable,
            ) {
                for tr in &media.tracks {
                    for s in &tr.samples {
                        if let Ok(nals) = iter_length_prefixed_nals(&s.data) {
                            annexb.extend_from_slice(&annexb_from_nals(nals));
                        }
                    }
                }
            }
            match codec {
                NalCodec::Avc => {
                    if let Some(body) = find_box_body(&bytes, b"avcC") {
                        if let Ok(r) =
                            <isobmff::AVCDecoderConfigurationRecord as broadcast_core::Parse>::parse(
                                body,
                            )
                        {
                            for n in r.sps.iter() {
                                out.push(n.get().to_vec());
                            }
                        }
                    }
                }
                NalCodec::Vvc => {
                    if let Some(body) = find_box_body(&bytes, b"vvcC") {
                        if let Ok(r) = isobmff::vvc_config::VvcConfigurationBox::parse_body(body) {
                            for a in &r.config.arrays {
                                if a.nal_unit_type == 15 {
                                    for n in &a.nalus {
                                        out.push(n.clone());
                                    }
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        "flv" => {
            if let Ok(media) = test_harness::collect::media_from_flv(&bytes) {
                for tr in &media.tracks {
                    for s in &tr.samples {
                        if let Ok(nals) = iter_length_prefixed_nals(&s.data) {
                            annexb.extend_from_slice(&annexb_from_nals(nals));
                        }
                    }
                }
            }
        }
        "ps" | "mpeg" | "mpg" => {
            if let Ok(media) = test_harness::collect::media_from_ps(&bytes, usize::MAX) {
                for tr in &media.tracks {
                    for s in &tr.samples {
                        if let Ok(nals) = iter_length_prefixed_nals(&s.data) {
                            annexb.extend_from_slice(&annexb_from_nals(nals));
                        }
                    }
                }
            }
        }
        "mkv" | "webm" => {
            if let Ok(media) = test_harness::collect::media_from_matroska(
                &bytes,
                test_harness::collect::CollectMode::Seekable,
            ) {
                for tr in &media.tracks {
                    for s in &tr.samples {
                        if let Ok(nals) = iter_length_prefixed_nals(&s.data) {
                            annexb.extend_from_slice(&annexb_from_nals(nals));
                        }
                    }
                }
            }
        }
        _ => annexb = bytes.clone(),
    }
    for n in iter_annexb_nals(&annexb) {
        let ty = broadcast_bitstream::nal::nal_unit_type(codec, n);
        let want = match codec {
            NalCodec::Avc => Some(7),
            _ => Some(15),
        };
        if ty == want {
            out.push(n.to_vec());
        }
    }
    out
}

fn hex(b: &[u8]) -> String {
    let mut s = String::with_capacity(b.len() * 2);
    for x in b {
        s.push_str(&format!("{x:02x}"));
    }
    s
}

fn dump_hex_nal(codec: &str, hex: &str) -> String {
    let nal: Vec<u8> = (0..hex.len() / 2)
        .map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap())
        .collect();
    let mut line = format!("{codec} {hex} |");
    if codec == "avc" {
        let err_str = |e: &broadcast_bitstream::Error| e.to_string();
        let sps = decode_avc_sps(&nal);
        let timing = decode_avc_vui_timing(&nal);
        let reorder = decode_avc_reorder_depth(&nal);
        let slice = decode_avc_slice_sps(&nal);
        let display = decode_avc_display_facts(&nal);
        match &sps {
            Ok(s) => line.push_str(&format!(
                " sps:{:?}",
                (
                    s.profile_idc(),
                    s.constraint_flags(),
                    s.level_idc(),
                    s.chroma_format_idc(),
                    s.separate_colour_plane(),
                    s.bit_depth_luma(),
                    s.bit_depth_chroma(),
                    s.frame_mbs_only(),
                    s.width(),
                    s.height(),
                    s.num_units_in_tick(),
                    s.time_scale()
                )
            )),
            Err(e) => line.push_str(&format!(" sps:ERR {} MESSAGE {}", e, err_str(e))),
        }
        match &timing {
            Ok(t) => line.push_str(&format!(
                " timing:{:?}",
                t.map(|t| (t.num_units_in_tick(), t.time_scale(), t.fixed_frame_rate()))
            )),
            Err(e) => line.push_str(&format!(" timing:ERR MESSAGE {}", err_str(e))),
        }
        match &reorder {
            Ok(r) => line.push_str(&format!(
                " reorder:{:?}",
                (
                    r.profile_idc(),
                    r.constraint_flags(),
                    r.max_num_reorder_frames(),
                    r.max_dec_frame_buffering(),
                    r.depth()
                )
            )),
            Err(e) => line.push_str(&format!(" reorder:ERR MESSAGE {}", err_str(e))),
        }
        match &slice {
            Ok(s) => line.push_str(&format!(
                " slice:{:?}",
                (
                    s.sps_id(),
                    s.separate_colour_plane(),
                    s.log2_max_frame_num(),
                    s.pic_order_cnt_type(),
                    s.log2_max_poc_lsb(),
                    s.delta_pic_order_always_zero(),
                    s.frame_mbs_only(),
                    s.mb_adaptive_frame_field(),
                    s.chroma_array_type(),
                    s.pic_size_in_map_units(),
                    s.pic_timing()
                        .map(|t| (t.delay_bits(), t.time_offset_length()))
                )
            )),
            Err(e) => line.push_str(&format!(" slice:ERR MESSAGE {}", err_str(e))),
        }
        match &display {
            Ok(d) => line.push_str(&format!(
                " display:{:?}",
                (
                    d.coded_width(),
                    d.coded_height(),
                    d.output_rect(),
                    d.default_display_rect(),
                    d.aspect_ratio(),
                    d.overscan_appropriate(),
                    d.video_signal(),
                    d.hrd()
                )
            )),
            Err(e) => line.push_str(&format!(" display:ERR MESSAGE {}", err_str(e))),
        }
    } else {
        match decode_vvc_sps(&nal) {
            Ok(i) => {
                line.push_str(&format!(
                    " sps:{:?}",
                    (
                        i.timing().map(|t| (
                            t.num_units_in_tick(),
                            t.time_scale(),
                            t.elemental_duration_in_tc(),
                            t.picture_rate()
                        )),
                        i.vui_aspect_ratio().map(|a| (a.idc(), a.extended_sar())),
                        i.max_sublayers_minus1(),
                        i.ptl_frame_only_constraint_flag(),
                        i.ptl_multilayer_enabled_flag(),
                        i.bit_depth_minus8(),
                        i.chroma_format_idc(),
                        i.general_profile_idc(),
                        i.general_tier_flag(),
                        i.general_level_idc(),
                        i.ptl().map(|p| (
                            p.general_profile_idc(),
                            p.general_tier_flag(),
                            p.general_level_idc(),
                            p.ptl_frame_only_constraint_flag(),
                            p.ptl_multilayer_enabled_flag(),
                            p.general_constraint_info().to_vec(),
                            p.ptl_sublayer_level_present_flag().to_vec(),
                            p.sublayer_level_idc().to_vec(),
                            p.general_sub_profile_idc().to_vec()
                        )),
                    )
                ));
                line.push_str(&format!(" spsw:{:?}", (i.width(), i.height())));
                line.push_str(&format!(
                    " sps2:{:?}",
                    (
                        i.width(),
                        i.height(),
                        i.display_width(),
                        i.display_height(),
                        i.sps_field_seq_flag(),
                        i.colour_description(),
                        i.vui_progressive_source_flag(),
                        i.vui_interlaced_source_flag(),
                        i.vui_non_packed_constraint_flag()
                    )
                ));
            }
            Err(e) => line.push_str(&format!(" sps:ERR MESSAGE {}", e)),
        }
    }
    line
}

#[test]
#[ignore]
fn facts_dump_damaged() {
    let Ok(input) = std::env::var("FACTS_DAMAGED_IN") else {
        eprintln!("set FACTS_DAMAGED_IN and FACTS_DUMP_OUT");
        return;
    };
    let out = std::env::var("FACTS_DUMP_OUT").expect("FACTS_DUMP_OUT");
    let text = std::fs::read_to_string(&input).expect("read input");
    let mut f = std::fs::File::create(&out).expect("create");
    for l in text.lines() {
        let mut it = l.split(' ');
        let codec = it.next().unwrap();
        let hex = it.next().unwrap();
        writeln!(f, "{}", dump_hex_nal(codec, hex)).unwrap();
    }
}

#[test]
#[ignore]
fn facts_dump() {
    let ws = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut roots = vec![ws.join("fixtures")];
    if let Some(p) = test_fixtures::private_root() {
        roots.push(p.join("fixtures"));
    }
    if let Some(p) = test_fixtures::conformance_root() {
        roots.push(p);
    }
    let mut files = Vec::new();
    for r in &roots {
        walk(r, &mut files);
    }
    files.sort();
    let mut lines = Vec::new();
    for file in &files {
        for nal in sps_nals(NalCodec::Avc, file) {
            let h = hex(&nal);
            let sps = decode_avc_sps(&nal);
            let timing = decode_avc_vui_timing(&nal);
            let reorder = decode_avc_reorder_depth(&nal);
            let slice = decode_avc_slice_sps(&nal);
            let display = decode_avc_display_facts(&nal);
            let mut line = format!("avc {} {h} |", file.display());
            match &sps {
                Ok(s) => line.push_str(&format!(
                    " sps:{:?}",
                    (
                        s.profile_idc(),
                        s.constraint_flags(),
                        s.level_idc(),
                        s.chroma_format_idc(),
                        s.separate_colour_plane(),
                        s.bit_depth_luma(),
                        s.bit_depth_chroma(),
                        s.frame_mbs_only(),
                        s.width(),
                        s.height(),
                        s.num_units_in_tick(),
                        s.time_scale()
                    )
                )),
                Err(e) => line.push_str(&format!(" sps:ERR {e}")),
            }
            match &timing {
                Ok(t) => line.push_str(&format!(
                    " timing:{:?}",
                    t.map(|t| (t.num_units_in_tick(), t.time_scale(), t.fixed_frame_rate()))
                )),
                Err(e) => line.push_str(&format!(" timing:ERR {e}")),
            }
            match &reorder {
                Ok(r) => line.push_str(&format!(
                    " reorder:{:?}",
                    (
                        r.profile_idc(),
                        r.constraint_flags(),
                        r.max_num_reorder_frames(),
                        r.max_dec_frame_buffering(),
                        r.depth()
                    )
                )),
                Err(e) => line.push_str(&format!(" reorder:ERR {e}")),
            }
            match &slice {
                Ok(s) => line.push_str(&format!(
                    " slice:{:?}",
                    (
                        s.sps_id(),
                        s.separate_colour_plane(),
                        s.log2_max_frame_num(),
                        s.pic_order_cnt_type(),
                        s.log2_max_poc_lsb(),
                        s.delta_pic_order_always_zero(),
                        s.frame_mbs_only(),
                        s.mb_adaptive_frame_field(),
                        s.chroma_array_type(),
                        s.pic_size_in_map_units(),
                        s.pic_timing()
                            .map(|t| (t.delay_bits(), t.time_offset_length()))
                    )
                )),
                Err(e) => line.push_str(&format!(" slice:ERR {e}")),
            }
            match &display {
                Ok(d) => line.push_str(&format!(
                    " display:{:?}",
                    (
                        d.coded_width(),
                        d.coded_height(),
                        d.output_rect(),
                        d.default_display_rect(),
                        d.aspect_ratio(),
                        d.overscan_appropriate(),
                        d.video_signal(),
                        d.hrd()
                    )
                )),
                Err(e) => line.push_str(&format!(" display:ERR {e}")),
            }
            lines.push(line);
        }
        for nal in sps_nals(NalCodec::Vvc, file) {
            let h = hex(&nal);
            let info = decode_vvc_sps(&nal);
            let mut line = format!("vvc {} {h} |", file.display());
            match &info {
                Ok(i) => {
                    line.push_str(&format!(
                        " sps:{:?}",
                        (
                            i.timing().map(|t| (
                                t.num_units_in_tick(),
                                t.time_scale(),
                                t.elemental_duration_in_tc(),
                                t.picture_rate()
                            )),
                            i.vui_aspect_ratio().map(|a| (a.idc(), a.extended_sar())),
                            i.max_sublayers_minus1(),
                            i.ptl_frame_only_constraint_flag(),
                            i.ptl_multilayer_enabled_flag(),
                            i.bit_depth_minus8(),
                            i.chroma_format_idc(),
                            i.general_profile_idc(),
                            i.general_tier_flag(),
                            i.general_level_idc(),
                            i.ptl().map(|p| (
                                p.general_profile_idc(),
                                p.general_tier_flag(),
                                p.general_level_idc(),
                                p.ptl_frame_only_constraint_flag(),
                                p.ptl_multilayer_enabled_flag(),
                                p.general_constraint_info().to_vec(),
                                p.ptl_sublayer_level_present_flag().to_vec(),
                                p.sublayer_level_idc().to_vec(),
                                p.general_sub_profile_idc().to_vec(),
                            )),
                        )
                    ));
                    line.push_str(&format!(
                        " sps2:{:?}",
                        (
                            i.width(),
                            i.height(),
                            i.display_width(),
                            i.display_height(),
                            i.sps_field_seq_flag(),
                            i.colour_description(),
                            i.vui_progressive_source_flag(),
                            i.vui_interlaced_source_flag(),
                            i.vui_non_packed_constraint_flag(),
                        )
                    ));
                }
                Err(e) => line.push_str(&format!(" sps:ERR {e}")),
            }
            lines.push(line);
        }
    }
    let Ok(out) = std::env::var("FACTS_DUMP_OUT") else {
        eprintln!("set FACTS_DUMP_OUT to a file path");
        return;
    };
    let mut f = std::fs::File::create(&out).expect("create dump");
    for l in &lines {
        writeln!(f, "{l}").unwrap();
    }
    eprintln!("wrote {} lines to {out}", lines.len());
}
