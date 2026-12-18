//! DVB (bitmap) subtitle extraction + a still-frame RGBA preview — GitHub
//! issue #662, item #5 ("caption preview") scoped to *container-level* DVB
//! subtitling (ETSI EN 300 743), not CEA-608/708 (which lives inside the
//! H.264 SEI bitstream and is out of scope for this project).
//!
//! Pipeline: find the PID(s) whose PMT ES_info carries a `subtitling_descriptor`
//! (ETSI EN 300 468 §6.2.42, tag 0x59) → reassemble that PID's PES stream
//! (`mpeg-pes`) → parse each PES payload's `PES_data_field` with `dvb-subtitle`
//! (ETSI EN 300 743 §7.2) → for the first page/region/object/CLUT combination
//! that fully resolves, decode the object's pixel-data sub-blocks (2/4/8-bit
//! run-length code strings, §7.2.5.2 Tables 22-26) through the page's CLUT
//! (§7.2.4 Table 16) into an RGBA8 still image.
//!
//! `dvb-subtitle` decodes the pixel-data run-length code strings
//! (`PixelDataSubBlock::runs`) and maps a pixel code through a CLUT to RGBA
//! (`ClutDefinitionSegment::rgba`); this module only paints the rows into an
//! image.
//!
//! Scope (deliberately not over-built per the issue): only the FIRST subtitle
//! PID found is reassembled/decoded; only the object's top field is decoded
//! (real captures are overwhelmingly progressive-as-single-field, i.e.
//! `bottom_field_data_block_length == 0`, so this covers the common case);
//! character-string and progressive (zlib) object coding are not rendered
//! (no pixels to decode — `dvb-subtitle` parses them, this module just skips
//! them for the preview).

use mpeg_ts::pid::Pid;
use std::collections::BTreeMap;

use broadcast_common::base64::base64_encode;
use broadcast_core::Parse;
use dvb_si::descriptors::AnyDescriptor;
use dvb_si::tables::pmt::PmtStream;
use dvb_subtitle::{
    AnySegment, ClutDefinitionSegment, DATA_IDENTIFIER, ObjectDataPayload, ObjectDataSegment,
    PageCompositionSegment, PesDataField, PixelDataSubBlock, PixelDepth, RegionCompositionSegment,
};
use mpeg_pes::{PesAssembler, PesPacket, StreamId};
use serde::Serialize;

/// `private_stream_1` — the PES `stream_id` DVB subtitle streams are carried
/// on (ETSI EN 300 743 §4.2, via ISO/IEC 13818-1 Table 2-22). The same PID
/// commonly multiplexes `padding_stream` (0xBE) PES too, which are not
/// subtitle data and must be filtered out by `stream_id` + `data_identifier`.
/// The most one reassembled PES packet may hold: the demo's own bound.
pub(crate) const PES_UNIT_BYTES: usize = 16 * 1024 * 1024;

/// Defensive cap on a single decoded pixel row. Real subtitle regions are
/// bounded by the spec to at most 720x576 (or the DDS display size); this
/// only guards against a malformed/adversarial run-length field blowing up
/// memory, mirroring the `MAX_*` caps in `lib.rs`.
const MAX_ROW_PIXELS: usize = 2048;
/// Defensive cap on the number of decoded rows (lines) per object, same
/// rationale as [`MAX_ROW_PIXELS`].
const MAX_SUBTITLE_ROWS: usize = 1152;

/// True if `stream`'s ES_info descriptor loop carries a `subtitling_descriptor`
/// (tag 0x59) — i.e. this elementary stream is a DVB subtitle component.
#[must_use]
pub fn stream_is_subtitle(stream: &PmtStream<'_>) -> bool {
    stream
        .es_info
        .iter()
        .any(|d| matches!(d, Ok(AnyDescriptor::Subtitling(_))))
}

/// One decoded pixel-data_sub-block: a row of CLUT-index pixel values plus
/// the bit depth it was decoded at.
struct RowData {
    depth: PixelDepth,
    indices: Vec<u8>,
}

/// A fully pixel-decoded `object_data_segment` (bitmap coding only).
struct DecodedObject {
    rows: Vec<RowData>,
}

/// The RGBA8 still-frame preview of one decoded subtitle object, ready to
/// paint onto a `<canvas>` via `ImageData`.
#[derive(Serialize)]
pub struct SubtitlePreview {
    /// The PID this preview was decoded from.
    pub pid: Pid,
    /// `page_id` of the page composition segment the region belongs to.
    pub page_id: u16,
    /// `region_id` of the resolved region.
    pub region_id: u8,
    pub width: u32,
    pub height: u32,
    /// RGBA8, row-major, top-to-bottom, standard (non-premultiplied) alpha —
    /// base64-encoded so it crosses the wasm_bindgen boundary as a plain
    /// string (decode client-side with `atob` + `Uint8ClampedArray`).
    pub rgba_base64: String,
}

/// The subtitle panel's report: what was found, how much was decoded, and
/// (if resolvable) a rendered preview.
#[derive(Serialize)]
pub struct SubtitleReport {
    /// Every PID whose PMT ES_info declared a `subtitling_descriptor`.
    pub pids: Vec<Pid>,
    /// `PES_data_field`s successfully reassembled and parsed on the tracked
    /// (first) subtitle PID.
    pub pes_fields: u64,
    /// Subtitling segments seen across those PES data fields.
    pub segments_seen: u64,
    /// PES or `PES_data_field` parse failures on the tracked PID.
    pub parse_errors: u64,
    pub preview: Option<SubtitlePreview>,
}

/// Maximum `page_composition_segment`s retained for preview building.
const MAX_PAGES: usize = 1_000;

/// Accumulates every subtitle PID discovered from the PMT and reassembles
/// each one's PES stream (a capture's PMT can advertise more subtitle
/// components than actually carry data — e.g. a second, unused program's
/// PMT — so every discovered PID is tracked, mirroring how `lib.rs` already
/// tracks one `PesAssembler` per video/audio/SCTE-35 PID). Regions/CLUTs/
/// objects are keyed by `(pid, id)` since `page_id`/`region_id`/`object_id`
/// are only unique *within* one subtitle component, not across PIDs.
#[derive(Default)]
pub struct SubtitleState {
    pids: Vec<Pid>,
    assemblers: BTreeMap<Pid, PesAssembler>,
    pages: Vec<(u16, PageCompositionSegment)>,
    regions: BTreeMap<(u16, u8), RegionCompositionSegment>,
    cluts: BTreeMap<(u16, u8), ClutDefinitionSegment>,
    objects: BTreeMap<(u16, u16), DecodedObject>,
    pes_fields: u64,
    segments_seen: u64,
    parse_errors: u64,
}

impl SubtitleState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record that `pid` declared a `subtitling_descriptor` and start
    /// reassembling its PES stream.
    pub fn note_pid(&mut self, pid: Pid) {
        if self.pids.contains(&pid) {
            return;
        }
        self.pids.push(pid);
        self.assemblers
            .insert(pid, PesAssembler::new(PES_UNIT_BYTES));
    }

    /// Feed one TS packet's payload and its continuity. A no-op for any PID
    /// that wasn't discovered via [`Self::note_pid`].
    pub fn feed(
        &mut self,
        pid: Pid,
        pusi: bool,
        payload: &[u8],
        continuity: Option<mpeg_ts::unit::Continuity>,
    ) {
        let Some(asm) = self.assemblers.get_mut(&pid) else {
            return;
        };
        asm.feed(pusi, payload, continuity);
        let completed: Vec<Vec<u8>> = std::iter::from_fn(|| asm.pop()).collect();
        let _ = asm.take_damage();
        for unit in completed {
            self.process_pes(pid, &unit);
        }
    }

    /// Flush any PES packet still buffered at end of stream, on every
    /// tracked PID.
    pub fn flush(&mut self) {
        let pids: Vec<Pid> = self.assemblers.keys().copied().collect();
        for pid in pids {
            let completed = self.assemblers.get_mut(&pid).and_then(PesAssembler::flush);
            if let Some(completed) = completed {
                self.process_pes(pid, &completed);
            }
        }
    }

    fn process_pes(&mut self, pid: Pid, bytes: &[u8]) {
        let pkt = match PesPacket::parse(bytes) {
            Ok(p) => p,
            Err(_) => {
                self.parse_errors += 1;
                return;
            }
        };
        // The same PID commonly multiplexes padding_stream PES too — only
        // private_stream_1 carrying data_identifier 0x20 is DVB subtitle.
        if pkt.stream_id != StreamId::PRIVATE_STREAM_1
            || pkt.payload.first() != Some(&DATA_IDENTIFIER)
        {
            return;
        }
        let field = match PesDataField::parse(pkt.payload) {
            Ok(f) => f,
            Err(_) => {
                self.parse_errors += 1;
                return;
            }
        };
        self.pes_fields += 1;
        for seg in &field.segments {
            self.segments_seen += 1;
            self.record_segment(pid, seg);
        }
    }

    fn record_segment(&mut self, pid: Pid, seg: &AnySegment<'_>) {
        match seg {
            AnySegment::PageComposition(pcs)
                // Memory bound only: a hostile capture of endless page
                // compositions grew this Vec without limit (audit
                // r14-DEMO-W2). Pages past the cap are NOT considered for the
                // preview, even if a later page would have resolved against
                // the final region/CLUT/object maps.
                if self.pages.len() < MAX_PAGES => {
                    self.pages.push((pid.value(), pcs.clone()));
                }
            AnySegment::RegionComposition(rcs) => {
                self.regions
                    .insert((pid.value(), rcs.region_id), rcs.clone());
            }
            AnySegment::ClutDefinition(cds) => {
                self.cluts.insert((pid.value(), cds.clut_id), cds.clone());
            }
            AnySegment::ObjectData(ods) => {
                if let Some(decoded) = decode_object(ods) {
                    self.objects.insert((pid.value(), ods.object_id), decoded);
                }
            }
            _ => {}
        }
    }

    /// Build the report, including a preview if a page/region/CLUT/object
    /// combination fully resolves.
    pub fn into_report(self) -> SubtitleReport {
        let preview = self.build_preview();
        SubtitleReport {
            pids: self.pids,
            pes_fields: self.pes_fields,
            segments_seen: self.segments_seen,
            parse_errors: self.parse_errors,
            preview,
        }
    }

    /// Walk pages → regions → objects in wire order (one subtitle component
    /// at a time), returning the first combination whose region has a
    /// resolvable CLUT and whose first object has decoded pixel rows.
    fn build_preview(&self) -> Option<SubtitlePreview> {
        for (pid, page) in &self.pages {
            for region_entry in &page.regions {
                let Some(region) = self.regions.get(&(*pid, region_entry.region_id)) else {
                    continue;
                };
                let Some(clut) = self.cluts.get(&(*pid, region.clut_id)) else {
                    continue;
                };
                for obj_entry in &region.objects {
                    let Some(decoded) = self.objects.get(&(*pid, obj_entry.object_id)) else {
                        continue;
                    };
                    if let Some(preview) = render_preview(
                        Pid::from_wire_masked(*pid),
                        page.page_id,
                        region,
                        clut,
                        decoded,
                    ) {
                        return Some(preview);
                    }
                }
            }
        }
        None
    }
}

/// Decode an `object_data_segment`'s pixel data (bitmap coding only) into
/// rows of CLUT-index pixel values. Returns `None` for character-string or
/// progressive (zlib) coding — not rendered in this v1 preview — or when no
/// pixel row could be decoded.
fn decode_object(seg: &ObjectDataSegment<'_>) -> Option<DecodedObject> {
    let ObjectDataPayload::InterlacedPixels(ip) = &seg.payload else {
        return None;
    };
    let mut rows = Vec::new();
    for sub in &ip.top_sub_blocks {
        let Some(row) = decode_row(sub) else {
            continue;
        };
        rows.push(row);
        if rows.len() >= MAX_SUBTITLE_ROWS {
            break;
        }
    }
    if rows.is_empty() {
        None
    } else {
        Some(DecodedObject { rows })
    }
}

/// Expand one code-string sub-block's runs into pixel indices, capped at
/// [`MAX_ROW_PIXELS`]. `None` for an end-of-line or map-table sub-block, which
/// is not a pixel row (map tables remap indices between mixed-depth code
/// strings and are skipped in this preview).
fn decode_row(sub: &PixelDataSubBlock<'_>) -> Option<RowData> {
    let depth = sub.depth()?;
    let mut indices = Vec::new();
    for run in sub.runs()? {
        let room = MAX_ROW_PIXELS.saturating_sub(indices.len());
        if room == 0 {
            break;
        }
        let len = (run.run_length as usize).min(room);
        indices.resize(indices.len() + len, run.pixel_code);
    }
    Some(RowData { depth, indices })
}

/// Render one decoded object, through `clut`, into an RGBA8 still preview.
/// `None` only if the object decoded to zero rows/columns (shouldn't happen
/// given [`decode_object`] already filters that).
fn render_preview(
    pid: Pid,
    page_id: u16,
    region: &RegionCompositionSegment,
    clut: &ClutDefinitionSegment,
    decoded: &DecodedObject,
) -> Option<SubtitlePreview> {
    let width = decoded.rows.iter().map(|r| r.indices.len()).max()?;
    let height = decoded.rows.len();
    if width == 0 || height == 0 {
        return None;
    }
    let mut rgba = vec![0u8; width * height * 4];
    for (y, row) in decoded.rows.iter().enumerate() {
        for x in 0..width {
            let color = match row.indices.get(x) {
                Some(&idx) => clut.rgba(idx, row.depth),
                None => [0, 0, 0, 0], // short row: pad fully transparent
            };
            let o = (y * width + x) * 4;
            rgba[o..o + 4].copy_from_slice(&color);
        }
    }
    Some(SubtitlePreview {
        pid,
        page_id,
        region_id: region.region_id,
        width: width as u32,
        height: height as u32,
        rgba_base64: base64_encode(&rgba),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use dvb_subtitle::DataType;

    fn row_indices(data_type: DataType, data: &[u8]) -> Vec<u8> {
        let block = PixelDataSubBlock::new(data_type, data).expect("valid sub-block");
        decode_row(&block).expect("code string").indices
    }

    fn decode_2bit_row(data: &[u8]) -> Vec<u8> {
        row_indices(DataType::CodeString2Bit, data)
    }

    fn decode_4bit_row(data: &[u8]) -> Vec<u8> {
        row_indices(DataType::CodeString4Bit, data)
    }

    fn decode_8bit_row(data: &[u8]) -> Vec<u8> {
        row_indices(DataType::CodeString8Bit, data)
    }

    #[test]
    fn stream_is_subtitle_detects_tag_0x59() {
        use dvb_si::descriptors::DescriptorLoop;
        use dvb_si::tables::pmt::StreamType;

        // subtitling_descriptor: tag 0x59, len 8, "eng", type 0x10 (DVB
        // subtitles normal), composition_page_id=1, ancillary_page_id=2.
        let raw = [0x59, 8, b'e', b'n', b'g', 0x10, 0x00, 0x01, 0x00, 0x02];
        let stream = PmtStream::new(
            StreamType::from_u8(0x06),
            Pid::from_const(0x100),
            DescriptorLoop::new(&raw),
        );
        assert!(stream_is_subtitle(&stream));

        let no_sub = PmtStream::new(
            StreamType::from_u8(0x06),
            Pid::from_const(0x101),
            DescriptorLoop::new(&[]),
        );
        assert!(!stream_is_subtitle(&no_sub));
    }

    /// Hand-built 2-bit code string covering every branch in Table 22/23:
    /// direct pixel, run_length_3-10, 1-pixel-colour-0, 2-pixel-colour-0,
    /// run_length_12-27, then end-of-string.
    #[test]
    fn decode_2bit_row_covers_every_branch() {
        // Bits (MSB-first), grouped for readability:
        // 01                      -> pixel colour 1
        // 00 1 011 10              -> 2-bit_zero, switch_1=1, run=0b011+3=6, code=0b10
        // 00 0 1                   -> 2-bit_zero, switch_1=0, switch_2=1 -> 1 pixel colour 0
        // 00 0 0 01                -> ..switch_2=0, switch_3=01 -> 2 pixels colour 0
        // 00 0 0 10 0000 01        -> switch_3=10, run=0000+12=12, code=01(=1)
        // 00 0 0 00                -> switch_3=00 -> end of string
        let bits = "01\
                     001011 10\
                     0001\
                     000001\
                     000010000001\
                     000000";
        let bytes = bits_to_bytes(bits);
        let out = decode_2bit_row(&bytes);
        let mut expected = vec![1u8];
        expected.extend(std::iter::repeat_n(0b10u8, 6));
        expected.push(0);
        expected.push(0);
        expected.push(0);
        expected.extend(std::iter::repeat_n(1u8, 12));
        assert_eq!(out, expected);
    }

    #[test]
    fn decode_4bit_row_covers_every_branch() {
        // 0001                    -> pixel colour 1
        // 0000 1 0 00 1000        -> 4-bit_zero, switch_1=1, switch_2=0, run=00+4=4, code=1000(=8)
        // 0000 0 011               -> 4-bit_zero, switch_1=0, n3=011(=3) -> run=3+2=5 colour 0
        // 0000 0 000               -> end of string
        let bits = "0001\
                     000010001000\
                     00000011\
                     00000000";
        let bytes = bits_to_bytes(bits);
        let out = decode_4bit_row(&bytes);
        let mut expected = vec![1u8];
        expected.extend(std::iter::repeat_n(8u8, 4));
        expected.extend(std::iter::repeat_n(0u8, 5));
        assert_eq!(out, expected);
    }

    #[test]
    fn decode_8bit_row_covers_every_branch() {
        let bytes = [
            0x05, // pixel colour 5
            0x00, 0x03, // run_length_1-127 = 3, colour 0
            0x00, 0x83, 0x07, // run: s1=1, run=3, colour 7
            0x00, 0x00, // end of string
        ];
        let out = decode_8bit_row(&bytes);
        let mut expected = vec![5u8];
        expected.extend(std::iter::repeat_n(0u8, 3));
        expected.extend(std::iter::repeat_n(7u8, 3));
        assert_eq!(out, expected);
    }

    /// Turn a whitespace-separated string of '0'/'1' bits into bytes,
    /// zero-padding the final byte — a compact way to write spec-table bit
    /// patterns for the decode tests above.
    fn bits_to_bytes(bits: &str) -> Vec<u8> {
        let clean: String = bits.chars().filter(|c| *c == '0' || *c == '1').collect();
        let mut out = Vec::new();
        let mut chars = clean.chars().peekable();
        while chars.peek().is_some() {
            let byte_bits: String = chars.by_ref().take(8).collect();
            let padded = format!("{byte_bits:0<8}");
            out.push(u8::from_str_radix(&padded, 2).unwrap());
        }
        out
    }
}
