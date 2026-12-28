//! Trace parsing and comparison against the parameter-set and header models.
//! Expected values come only from ffmpeg's `trace_headers` output.

use std::collections::BTreeMap;
use std::path::Path;

use broadcast_bitstream::annexb::{annexb_from_nals, iter_annexb_nals, iter_length_prefixed_nals};
use broadcast_bitstream::avc_params::{AvcPictureParameterSet, AvcSequenceParameterSet};
use broadcast_bitstream::bitreader::BitReader;
use broadcast_bitstream::hevc_params::{
    HevcPictureParameterSet, HevcSequenceParameterSet, HevcVideoParameterSet,
};
use broadcast_bitstream::nal::NalCodec;
use broadcast_bitstream::vvc::pps::VvcPps;
use broadcast_bitstream::vvc::ps::{VvcSequenceParameterSet, VvcVideoParameterSet};
use broadcast_bitstream::vvc::slice::{VvcPictureHeader, VvcSliceHeader};
use broadcast_core::Parse;

#[derive(Default)]
pub struct Tally {
    pub streams: usize,
    pub plain: bool,
    pub elements: BTreeMap<String, usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Int(i64),
    Bool(bool),
    Text(String),
}

#[derive(Clone, Debug)]
pub enum Node {
    Struct(Vec<(String, Node)>),
    Seq(Vec<Node>),
    Value(Value),
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Vps,
    Sps,
    Pps,
    Ph,
    Sh,
}

#[derive(Debug, Default, Clone)]
pub struct Traced {
    pub names: Vec<String>,
    pub values: Vec<i64>,
    pub bits: Vec<usize>,
}

impl Traced {
    pub fn map(&self) -> BTreeMap<String, Vec<i64>> {
        let mut m: BTreeMap<String, Vec<i64>> = BTreeMap::new();
        for (n, v) in self.names.iter().zip(&self.values) {
            m.entry(n.clone()).or_default().push(*v);
        }
        m
    }
}

#[derive(Debug, Default)]
pub struct Trace {
    pub structures: Vec<(Kind, Traced)>,
}

impl Trace {
    pub fn is_empty(&self) -> bool {
        self.structures.is_empty()
    }
}

fn strip_index(name: &str) -> String {
    match name.find('[') {
        Some(i) => format!("{}[]", &name[..i]),
        None => name.to_string(),
    }
}

fn section_kind(heading: &str) -> Option<Kind> {
    let h = heading.trim();
    match h {
        "Video Parameter Set" => Some(Kind::Vps),
        "Sequence Parameter Set" => Some(Kind::Sps),
        "Picture Parameter Set" => Some(Kind::Pps),
        "Picture Header" => Some(Kind::Ph),
        "Slice Header" | "Slice Segment Header" => Some(Kind::Sh),
        _ => None,
    }
}

pub fn parse_trace(stderr: &str) -> Trace {
    let mut tag: Option<String> = None;
    let mut trace = Trace::default();
    let mut current: Option<(Kind, Traced)> = None;
    for line in stderr.lines() {
        let Some(rest) = line.strip_prefix("[trace_headers @ ") else {
            continue;
        };
        let Some((t, rest)) = rest.split_once("] ") else {
            continue;
        };
        match &tag {
            None => tag = Some(t.to_string()),
            Some(me) if me == t => {}
            Some(_) => continue,
        }
        let words: Vec<&str> = rest.split_whitespace().collect();
        let first = words.first().copied().unwrap_or("");
        if first.parse::<usize>().is_err() {
            if let Some(prev) = current.take() {
                trace.structures.push(prev);
            }
            if let Some(kind) = section_kind(rest) {
                current = Some((kind, Traced::default()));
            }
            continue;
        }
        let Some(entry) = current.as_mut() else {
            continue;
        };
        let Ok(bit) = first.parse::<usize>() else {
            continue;
        };
        let Some(rest_no_bit) = rest.strip_prefix(first) else {
            continue;
        };
        let rest_no_bit = rest_no_bit.trim_start();
        let name_end = rest_no_bit.find(' ').unwrap_or(rest_no_bit.len());
        let name = &rest_no_bit[..name_end];
        let after = &rest_no_bit[name_end..];
        let Some((_, value)) = after.rsplit_once('=') else {
            continue;
        };
        let Ok(value) = value.trim().parse::<i64>() else {
            continue;
        };
        entry.1.names.push(strip_index(name));
        entry.1.values.push(value);
        entry.1.bits.push(bit);
    }
    if let Some(prev) = current {
        trace.structures.push(prev);
    }
    trace
}

pub fn parse_debug(text: &str) -> Node {
    let bytes = text.as_bytes();
    let mut pos = 0usize;
    parse_node(bytes, &mut pos)
}

fn skip_ws(b: &[u8], p: &mut usize) {
    while *p < b.len() && b[*p].is_ascii_whitespace() {
        *p += 1;
    }
}

fn ident(b: &[u8], p: &mut usize) -> String {
    let start = *p;
    while *p < b.len() && (b[*p].is_ascii_alphanumeric() || b[*p] == b'_') {
        *p += 1;
    }
    String::from_utf8_lossy(&b[start..*p]).to_string()
}

fn parse_node(b: &[u8], p: &mut usize) -> Node {
    skip_ws(b, p);
    if *p >= b.len() {
        return Node::None;
    }
    match b[*p] {
        b'[' => parse_seq(b, p),
        _ => parse_atom(b, p),
    }
}

fn parse_seq(b: &[u8], p: &mut usize) -> Node {
    *p += 1;
    let mut items = Vec::new();
    loop {
        skip_ws(b, p);
        if *p >= b.len() {
            break;
        }
        if b[*p] == b']' {
            *p += 1;
            break;
        }
        items.push(parse_node(b, p));
        skip_ws(b, p);
        if *p < b.len() && b[*p] == b',' {
            *p += 1;
        }
    }
    Node::Seq(items)
}

fn parse_struct_body(b: &[u8], p: &mut usize) -> Node {
    // positioned at '{'
    *p += 1;
    let mut fields = Vec::new();
    loop {
        skip_ws(b, p);
        if *p >= b.len() {
            break;
        }
        if b[*p] == b'}' {
            *p += 1;
            break;
        }
        let name = ident(b, p);
        skip_ws(b, p);
        if *p < b.len() && b[*p] == b':' {
            *p += 1;
        }
        let value = parse_node(b, p);
        fields.push((name, value));
        skip_ws(b, p);
        if *p < b.len() && b[*p] == b',' {
            *p += 1;
        }
    }
    Node::Struct(fields)
}

fn parse_atom(b: &[u8], p: &mut usize) -> Node {
    let start = *p;
    while *p < b.len() && (b[*p].is_ascii_alphanumeric() || b[*p] == b'_' || b[*p] == b'-') {
        *p += 1;
    }
    let word = String::from_utf8_lossy(&b[start..*p]).to_string();
    skip_ws(b, p);
    if *p < b.len() && b[*p] == b'(' {
        return parse_tuple(b, p, &word);
    }
    match word.as_str() {
        "None" => Node::None,
        "true" => Node::Value(Value::Bool(true)),
        "false" => Node::Value(Value::Bool(false)),
        _ => match word.parse::<i64>() {
            Ok(v) => Node::Value(Value::Int(v)),
            Err(_) => {
                if *p < b.len() && b[*p] == b'{' {
                    parse_struct_body(b, p)
                } else {
                    Node::Value(Value::Text(word))
                }
            }
        },
    }
}

fn parse_tuple(b: &[u8], p: &mut usize, word: &str) -> Node {
    // positioned at '('
    *p += 1;
    let mut items = Vec::new();
    loop {
        skip_ws(b, p);
        if *p >= b.len() {
            break;
        }
        if b[*p] == b')' {
            *p += 1;
            break;
        }
        items.push(parse_node(b, p));
        skip_ws(b, p);
        if *p < b.len() && b[*p] == b',' {
            *p += 1;
        }
    }
    match word {
        "Some" => items.into_iter().next().unwrap_or(Node::None),
        _ => Node::Seq(items),
    }
}

fn flatten(node: &Node, prefix: &str, out: &mut BTreeMap<String, Vec<i64>>) {
    match node {
        Node::Struct(fields) => {
            for (name, v) in fields {
                let key = if prefix.is_empty() {
                    name.clone()
                } else {
                    format!("{prefix}.{name}")
                };
                flatten(v, &key, out);
            }
        }
        Node::Seq(items) => {
            for v in items {
                flatten(v, &format!("{prefix}[]"), out);
            }
        }
        Node::Value(Value::Int(v)) => {
            out.entry(prefix.to_string()).or_default().push(*v);
            let leaf = prefix.rsplit('.').next().unwrap_or(prefix);
            let leaf = leaf.strip_suffix("[]").unwrap_or(leaf);
            if leaf != prefix {
                let leaf_key = if prefix.ends_with("[]") {
                    format!("{leaf}[]")
                } else {
                    leaf.to_string()
                };
                // Nested struct fields are indexed under their bare syntax
                // name too: a picture header carried inside a slice header
                // is traced under its own field names (ph_*), without a
                // prefix.
                if leaf.starts_with("ph_") || leaf.starts_with("sh_") {
                    out.entry(leaf_key).or_default().push(*v);
                }
            }
        }
        Node::Value(Value::Bool(v)) => {
            out.entry(prefix.to_string())
                .or_default()
                .push(i64::from(*v));
            let leaf = prefix.rsplit('.').next().unwrap_or(prefix);
            if leaf != prefix && (leaf.starts_with("ph_") || leaf.starts_with("sh_")) {
                out.entry(leaf.to_string()).or_default().push(i64::from(*v));
            }
        }
        Node::Value(Value::Text(t)) => {
            let _ = t;
        }
        Node::None => {}
    }
}

pub fn debug_fields<T: std::fmt::Debug>(value: &T) -> BTreeMap<String, Vec<i64>> {
    let text = format!("{value:?}");
    let node = parse_debug(&text);
    let mut out = BTreeMap::new();
    flatten(&node, "", &mut out);
    out
}

/// NAL units of a media file in decode order, as Annex B access units
/// (delivered through this crate's own demuxer where it reads the file).
pub fn nals_of(path: &Path) -> Vec<Vec<u8>> {
    let Ok(bytes) = std::fs::read(path) else {
        return Vec::new();
    };
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let media = match ext.as_str() {
        "ts" | "m2ts" => test_harness::collect::media_from_ts(&bytes).ok(),
        "mp4" | "m4s" | "mov" | "3gp" => test_harness::collect::media_from_mp4(
            &bytes,
            test_harness::collect::CollectMode::Seekable,
        )
        .ok(),
        "flv" => test_harness::collect::media_from_flv(&bytes).ok(),
        "ps" | "mpeg" | "mpg" => test_harness::collect::media_from_ps(&bytes, usize::MAX).ok(),
        "mkv" | "webm" => test_harness::collect::media_from_matroska(
            &bytes,
            test_harness::collect::CollectMode::Seekable,
        )
        .ok(),
        _ => None,
    };
    if let Some(media) = media {
        let mut out = Vec::new();
        if matches!(ext.as_str(), "mp4" | "m4s" | "mov" | "3gp") {
            if let Some(body) = find_box_body(&bytes, b"vvcC") {
                if let Ok(record) = isobmff::vvc_config::VvcConfigurationBox::parse_body(body) {
                    for array in &record.config.arrays {
                        out.extend_from_slice(&annexb_from_nals(
                            array.nalus.iter().map(|n| n.as_slice()),
                        ));
                    }
                }
            } else if let Some(body) = find_box_body(&bytes, b"hvcC") {
                if let Ok(record) = isobmff::HEVCDecoderConfigurationRecord::parse(body) {
                    for array in &record.arrays {
                        out.extend_from_slice(&annexb_from_nals(
                            array.nalus.iter().map(|n| n.get()),
                        ));
                    }
                }
            } else if let Some(body) = find_box_body(&bytes, b"avcC") {
                if let Ok(record) = isobmff::AVCDecoderConfigurationRecord::parse(body) {
                    for n in record.sps.iter() {
                        out.extend_from_slice(&[0, 0, 0, 1]);
                        out.extend_from_slice(n.get());
                    }
                    for n in record.pps.iter() {
                        out.extend_from_slice(&[0, 0, 0, 1]);
                        out.extend_from_slice(n.get());
                    }
                }
            }
        }
        for track in &media.tracks {
            for sample in &track.samples {
                if let Ok(nals) = iter_length_prefixed_nals(&sample.data) {
                    out.extend_from_slice(&annexb_from_nals(nals));
                }
            }
        }
        return iter_annexb_nals(&out).map(<[u8]>::to_vec).collect();
    }
    let annexb = bytes;
    iter_annexb_nals(&annexb).map(<[u8]>::to_vec).collect()
}

fn plain_annexb(path: &Path) -> Vec<Vec<u8>> {
    let Ok(bytes) = std::fs::read(path) else {
        return Vec::new();
    };
    iter_annexb_nals(&bytes).map(<[u8]>::to_vec).collect()
}

pub fn compare_file(
    path: &Path,
    codec: &str,
    trace: &Trace,
    use_demuxed_nals: bool,
    tally: &mut Tally,
    skipped_partial: &mut bool,
) -> Vec<String> {
    let nals = if use_demuxed_nals {
        nals_of(path)
    } else {
        plain_annexb(path)
    };
    let codec_enum = match codec {
        "h264" => NalCodec::Avc,
        "hevc" => NalCodec::Hevc,
        _ => NalCodec::Vvc,
    };
    let mut diffs = Vec::new();
    let tally_elements = |kind: &str, n: usize, tally: &mut Tally| {
        *tally.elements.entry(kind.to_string()).or_default() += n;
    };
    let structures: Vec<(Kind, &Traced)> = trace.structures.iter().map(|(k, t)| (*k, t)).collect();
    let mut si = 0usize;
    let mut sps_by_id: BTreeMap<u8, VvcSequenceParameterSet> = BTreeMap::new();
    let mut pps_by_id: BTreeMap<u8, VvcPps> = BTreeMap::new();
    let mut current_ph: Option<VvcPictureHeader> = None;
    for nal in &nals {
        let kind = nal_kind(codec_enum, nal);
        if codec_enum == NalCodec::Vvc {
            match kind {
                Some(Kind::Sps) => {
                    if let Ok(sps) = VvcSequenceParameterSet::parse(nal) {
                        sps_by_id.insert(sps.sps_seq_parameter_set_id(), sps);
                    }
                }
                Some(Kind::Pps) => {
                    if let Some(sps_id) = vvc_pps_sps_id(nal)
                        && let Some(sps) = sps_by_id.get(&sps_id)
                        && let Ok(pps) = VvcPps::parse(nal, sps)
                    {
                        pps_by_id.insert(pps.pps_pic_parameter_set_id(), pps);
                    }
                }
                Some(Kind::Ph) => {
                    if let Some(pps_id) = vvc_ph_pps_id(nal)
                        && let Some(pps) = pps_by_id.get(&pps_id)
                        && let Some(sps) = sps_by_id.get(&pps.pps_seq_parameter_set_id())
                    {
                        current_ph = VvcPictureHeader::parse(nal, sps, pps).ok();
                    } else {
                        current_ph = None;
                    }
                }
                _ => {}
            }
        }
        let Some(kind) = kind else { continue };
        if si >= structures.len() {
            break;
        }
        let (tk, tr) = structures[si];
        if tk != kind {
            continue;
        }
        si += 1;
        if !parses_in_ffmpeg(tr) {
            *skipped_partial = true;
            continue;
        }
        let parsed: Result<BTreeMap<String, Vec<i64>>, String> = match (codec_enum, kind) {
            (NalCodec::Avc, Kind::Sps) => AvcSequenceParameterSet::parse(nal)
                .map(|m| debug_fields(&m))
                .map_err(|e| e.to_string()),
            (NalCodec::Avc, Kind::Pps) => AvcPictureParameterSet::parse_without_sps(nal)
                .map(|m| debug_fields(&m))
                .map_err(|e| e.to_string()),
            (NalCodec::Hevc, Kind::Vps) => HevcVideoParameterSet::parse(nal)
                .map(|m| debug_fields(&m))
                .map_err(|e| e.to_string()),
            (NalCodec::Hevc, Kind::Sps) => HevcSequenceParameterSet::parse(nal)
                .map(|m| debug_fields(&m))
                .map_err(|e| e.to_string()),
            (NalCodec::Hevc, Kind::Pps) => HevcPictureParameterSet::parse(nal)
                .map(|m| debug_fields(&m))
                .map_err(|e| e.to_string()),
            (NalCodec::Vvc, Kind::Vps) => VvcVideoParameterSet::parse(nal)
                .map(|m| debug_fields(&m))
                .map_err(|e| e.to_string()),
            (NalCodec::Vvc, Kind::Sps) => VvcSequenceParameterSet::parse(nal)
                .map(|m| debug_fields(&m))
                .map_err(|e| e.to_string()),
            (NalCodec::Vvc, Kind::Pps) => {
                let Some(sps_id) = vvc_pps_sps_id(nal) else {
                    *skipped_partial = true;
                    continue;
                };
                let Some(sps) = sps_by_id.get(&sps_id) else {
                    *skipped_partial = true;
                    continue;
                };
                VvcPps::parse(nal, sps)
                    .map(|m| debug_fields(&m))
                    .map_err(|e| e.to_string())
            }
            (NalCodec::Vvc, Kind::Ph) => {
                let Some(pps_id) = vvc_ph_pps_id(nal) else {
                    *skipped_partial = true;
                    continue;
                };
                let (Some(pps), Some(sps)) = (
                    pps_by_id.get(&pps_id),
                    pps_by_id
                        .get(&pps_id)
                        .and_then(|p| sps_by_id.get(&p.pps_seq_parameter_set_id())),
                ) else {
                    *skipped_partial = true;
                    continue;
                };
                VvcPictureHeader::parse(nal, sps, pps)
                    .map(|m| debug_fields(&m))
                    .map_err(|e| e.to_string())
            }
            (NalCodec::Vvc, Kind::Sh) => {
                let Some((sps, pps, ph)) =
                    vvc_slice_context(&sps_by_id, &pps_by_id, current_ph.as_ref(), nal)
                else {
                    *skipped_partial = true;
                    continue;
                };
                VvcSliceHeader::parse(nal, sps, pps, ph)
                    .map(|m| debug_fields(&m))
                    .map_err(|e| e.to_string())
            }
            _ => continue,
        };
        let fields = match parsed {
            Ok(f) => f,
            Err(e) => {
                if e.starts_with("unsupported:") {
                    *skipped_partial = true;
                } else {
                    diffs.push(format!("{kind:?} nal parse failed: {e}"));
                }
                continue;
            }
        };
        let expected = tr.map();
        let compared = compare_maps(&expected, &fields, &mut diffs, kind);
        tally_elements(&format!("{codec}-{kind:?}"), compared, tally);
    }
    tally.streams += 1;
    if !use_demuxed_nals {
        tally.plain = true;
    }
    diffs
}

fn compare_maps(
    expected: &BTreeMap<String, Vec<i64>>,
    actual: &BTreeMap<String, Vec<i64>>,
    diffs: &mut Vec<String>,
    kind: Kind,
) -> usize {
    let mut compared = 0usize;
    for (name, values) in expected {
        let Some(mine) = actual.get(name) else {
            continue;
        };
        compared += values.len().min(mine.len());
        if values != mine {
            diffs.push(format!("{kind:?} {name}: trace {values:?} model {mine:?}"));
        }
    }
    compared
}

fn nal_kind(codec: NalCodec, nal: &[u8]) -> Option<Kind> {
    use broadcast_bitstream::nal::nal_unit_type;
    let t = nal_unit_type(codec, nal)?;
    match codec {
        NalCodec::Avc => match t {
            7 => Some(Kind::Sps),
            8 => Some(Kind::Pps),
            _ => None,
        },
        NalCodec::Hevc => match t {
            32 => Some(Kind::Vps),
            33 => Some(Kind::Sps),
            34 => Some(Kind::Pps),
            _ => None,
        },
        NalCodec::Vvc => match t {
            14 => Some(Kind::Vps),
            15 => Some(Kind::Sps),
            16 => Some(Kind::Pps),
            19 => Some(Kind::Ph),
            0..=11 => Some(Kind::Sh),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_parser_reads_a_struct() {
        let node = parse_debug(
            "AvcSequenceParameterSet { forbidden_zero_bit: false, profile_idc: 100, vui: Some(AvcVui { aspect_ratio_idc: 1, nal_hrd_parameters: None }), offset_for_ref_frame: [1, -2] }",
        );
        let mut out = BTreeMap::new();
        flatten(&node, "", &mut out);
        assert_eq!(out.get("profile_idc"), Some(&vec![100]));
        assert_eq!(out.get("vui.aspect_ratio_idc"), Some(&vec![1]));
        assert_eq!(out.get("offset_for_ref_frame[]"), Some(&vec![1, -2]));
    }
}

fn parses_in_ffmpeg(tr: &Traced) -> bool {
    tr.names
        .iter()
        .any(|n| n.ends_with("rbsp_stop_one_bit") || n == "byte_alignment_bit_equal_to_one")
}

/// Whether the file carries sample encryption (a `sinf` box in its MP4 bytes):
/// ffmpeg decrypts it (or, without the key, reads garbage), so the NAL bytes
/// the demuxer returns and the ones traced are not the coded bytes.
pub fn is_sample_encrypted(path: &Path) -> bool {
    let Ok(bytes) = std::fs::read(path) else {
        return false;
    };
    bytes.windows(4).any(|w| w == b"sinf")
}

fn vvc_pps_sps_id(nal: &[u8]) -> Option<u8> {
    let mut r = BitReader::with_unescape(nal.get(2..)?, "VVC PPS").ok()?;
    r.read_bits(6, "pps_pic_parameter_set_id").ok()?;
    r.read_bits(4, "pps_seq_parameter_set_id")
        .ok()
        .map(|v| v as u8)
}

fn vvc_ph_pps_id(nal: &[u8]) -> Option<u8> {
    let mut r = BitReader::with_unescape(nal.get(2..)?, "VVC PH").ok()?;
    let gdr = r.read_flag("ph_gdr_or_irap_pic_flag").ok()?;
    r.read_flag("ph_non_ref_pic_flag").ok()?;
    if gdr {
        r.read_flag("ph_gdr_pic_flag").ok()?;
    }
    let inter = r.read_flag("ph_inter_slice_allowed_flag").ok()?;
    if inter {
        r.read_flag("ph_intra_slice_allowed_flag").ok()?;
    }
    r.read_ue("ph_pic_parameter_set_id")
        .ok()
        .and_then(|v| u8::try_from(v).ok())
}

fn vvc_slice_inline_pps_id(nal: &[u8]) -> Option<Option<u8>> {
    let mut r = BitReader::with_unescape(nal.get(2..)?, "VVC SH").ok()?;
    let inline = r.read_flag("sh_picture_header_in_slice_header_flag").ok()?;
    if !inline {
        return Some(None);
    }
    let gdr = r.read_flag("ph_gdr_or_irap_pic_flag").ok()?;
    r.read_flag("ph_non_ref_pic_flag").ok()?;
    if gdr {
        r.read_flag("ph_gdr_pic_flag").ok()?;
    }
    let inter = r.read_flag("ph_inter_slice_allowed_flag").ok()?;
    if inter {
        r.read_flag("ph_intra_slice_allowed_flag").ok()?;
    }
    r.read_ue("ph_pic_parameter_set_id")
        .ok()
        .and_then(|v| u8::try_from(v).ok())
        .map(Some)
}

fn vvc_slice_context<'a>(
    sps_by_id: &'a BTreeMap<u8, VvcSequenceParameterSet>,
    pps_by_id: &'a BTreeMap<u8, VvcPps>,
    current_ph: Option<&'a VvcPictureHeader>,
    nal: &[u8],
) -> Option<(
    &'a VvcSequenceParameterSet,
    &'a VvcPps,
    Option<&'a VvcPictureHeader>,
)> {
    let inline = vvc_slice_inline_pps_id(nal)?;
    let pps_id = match inline {
        Some(id) => id,
        None => current_ph?.ph_pic_parameter_set_id(),
    };
    let pps = pps_by_id.get(&pps_id)?;
    let sps = sps_by_id.get(&pps.pps_seq_parameter_set_id())?;
    if inline.is_some() {
        Some((sps, pps, None))
    } else {
        Some((sps, pps, current_ph))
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
