//! Shared builders for the decoder tests (`decoder_display_set.rs`,
//! `decoder_state.rs`). Test files import what they use from here.

use broadcast_core::{Parse, Serialize};
use dvb_subtitle::{
    AnySegment, ClutEntry, DATA_IDENTIFIER, END_OF_PES_MARKER, EndOfDisplaySetSegment, MapTable,
    PageCompositionSegment, PageRegionEntry, PageState, PixelDepth, PixelRun,
    RegionCompositionSegment, RegionDepth, RegionLevelOfCompatibility,
};

/// The composition page of the test service.
pub const COMPOSITION: u16 = 0x0001;
/// The ancillary page of the test service.
pub const ANCILLARY: u16 = 0x0002;
/// A page that is not the test service.
pub const OTHER_PAGE: u16 = 0x0042;

/// One pixel run of a pixel-data code string.
pub fn run(pixel_code: u8, run_length: u32) -> PixelRun {
    PixelRun {
        pixel_code,
        run_length,
    }
}

/// A page composition segment.
pub fn pc(
    page_id: u16,
    time_out: u8,
    state: PageState,
    regions: &[(u8, u16, u16)],
) -> AnySegment<'static> {
    AnySegment::PageComposition(PageCompositionSegment {
        page_id,
        page_time_out: time_out,
        page_version_number: 0,
        page_state: state,
        reserved: 0,
        regions: regions
            .iter()
            .map(|&(region_id, x, y)| PageRegionEntry {
                region_id,
                reserved: 0,
                region_horizontal_address: x,
                region_vertical_address: y,
            })
            .collect(),
        trailing: Vec::new(),
    })
}

/// An end-of-display-set segment.
pub fn eds(page_id: u16) -> AnySegment<'static> {
    AnySegment::EndOfDisplaySet(EndOfDisplaySetSegment {
        page_id,
        trailing: Vec::new(),
    })
}

fn depth(d: PixelDepth) -> RegionDepth {
    match d {
        PixelDepth::Two => RegionDepth::Depth2Bit,
        PixelDepth::Four => RegionDepth::Depth4Bit,
        PixelDepth::Eight => RegionDepth::Depth8Bit,
        _ => RegionDepth::Depth8Bit,
    }
}

fn compat(d: PixelDepth) -> RegionLevelOfCompatibility {
    match d {
        PixelDepth::Two => RegionLevelOfCompatibility::Clut2Bit,
        PixelDepth::Four => RegionLevelOfCompatibility::Clut4Bit,
        PixelDepth::Eight => RegionLevelOfCompatibility::Clut8Bit,
        _ => RegionLevelOfCompatibility::Clut8Bit,
    }
}

/// A region composition segment; `fill` is `Some(code)` when the fill flag is
/// set (the code is the region's depth pixel code).
pub fn region(
    page_id: u16,
    region_id: u8,
    width: u16,
    height: u16,
    d: PixelDepth,
    clut_id: u8,
    fill: Option<u8>,
    objects: Vec<dvb_subtitle::RegionObjectEntry>,
) -> AnySegment<'static> {
    let fill_code = fill.unwrap_or(0);
    let code_for = |code_depth: PixelDepth| -> u8 { if code_depth == d { fill_code } else { 0 } };
    AnySegment::RegionComposition(RegionCompositionSegment {
        page_id,
        region_id,
        region_version_number: 0,
        region_fill_flag: fill.is_some(),
        reserved_byte1: 0,
        region_width: width,
        region_height: height,
        region_level_of_compatibility: compat(d),
        region_depth: depth(d),
        reserved_byte6: 0,
        clut_id,
        region_8bit_pixel_code: code_for(PixelDepth::Eight),
        region_4bit_pixel_code: code_for(PixelDepth::Four),
        region_2bit_pixel_code: code_for(PixelDepth::Two),
        reserved_byte9: 0,
        objects,
        trailing: Vec::new(),
    })
}

/// A basic-object bitmap reference at `(x, y)` inside the region.
pub fn object_ref(object_id: u16, x: u16, y: u16) -> dvb_subtitle::RegionObjectEntry {
    dvb_subtitle::RegionObjectEntry {
        object_id,
        object_type: dvb_subtitle::ObjectType::BasicBitmap,
        object_provider_flag: dvb_subtitle::ObjectProviderFlag::InStream,
        object_horizontal_position: x,
        object_vertical_position: y,
        reserved: 0,
        character_pixel_codes: None,
    }
}

/// A full-range CLUT entry for depth `d`.
pub fn entry(id: u8, d: PixelDepth, y: u8, cr: u8, cb: u8, t: u8) -> ClutEntry {
    ClutEntry {
        clut_entry_id: id,
        flag_2bit: matches!(d, PixelDepth::Two),
        flag_4bit: matches!(d, PixelDepth::Four),
        flag_8bit: matches!(d, PixelDepth::Eight),
        reserved_flags: 0,
        full_range_flag: true,
        y_value: y,
        cr_value: cr,
        cb_value: cb,
        t_value: t,
    }
}

/// Serialize `typed` segments and `raw` segments into a PES data field.
pub fn pes_bytes(typed: &[AnySegment<'_>], raw: &[&[u8]]) -> Vec<u8> {
    let mut out = vec![DATA_IDENTIFIER, 0x00];
    let mut ends = Vec::new();
    for s in typed {
        if matches!(s, AnySegment::EndOfDisplaySet(_)) {
            ends.push(s);
        } else {
            out.extend_from_slice(&segment_bytes(s));
        }
    }
    for r in raw {
        out.extend_from_slice(r);
    }
    for e in ends {
        out.extend_from_slice(&segment_bytes(e));
    }
    out.push(END_OF_PES_MARKER);
    out
}

/// Serialize one typed segment back to bytes.
pub fn segment_bytes(segment: &AnySegment<'_>) -> Vec<u8> {
    match segment {
        AnySegment::PageComposition(s) => <PageCompositionSegment as Serialize>::try_to_bytes(s),
        AnySegment::RegionComposition(s) => {
            <RegionCompositionSegment as Serialize>::try_to_bytes(s)
        }
        AnySegment::ClutDefinition(s) => {
            <dvb_subtitle::ClutDefinitionSegment as Serialize>::try_to_bytes(s)
        }
        AnySegment::ObjectData(s) => {
            <dvb_subtitle::ObjectDataSegment as Serialize>::try_to_bytes(s)
        }
        AnySegment::DisplayDefinition(s) => {
            <dvb_subtitle::DisplayDefinitionSegment as Serialize>::try_to_bytes(s)
        }
        AnySegment::DisparitySignalling(s) => {
            <dvb_subtitle::DisparitySignallingSegment as Serialize>::try_to_bytes(s)
        }
        AnySegment::AlternativeClut(s) => {
            <dvb_subtitle::AlternativeClutSegment as Serialize>::try_to_bytes(s)
        }
        AnySegment::EndOfDisplaySet(s) => <EndOfDisplaySetSegment as Serialize>::try_to_bytes(s),
        AnySegment::Stuffing(s) => <dvb_subtitle::StuffingSegment as Serialize>::try_to_bytes(s),
        other => panic!("no serializer for {}", other.name()),
    }
    .expect("segment serializes")
}

fn raw_segment(segment_type: u8, page_id: u16, body: &[u8]) -> Vec<u8> {
    let mut raw = vec![0x0F, segment_type];
    raw.extend_from_slice(&page_id.to_be_bytes());
    raw.extend_from_slice(&(body.len() as u16).to_be_bytes());
    raw.extend_from_slice(body);
    raw
}

/// The bytes of a CLUT definition segment (Table 16). The typed struct's
/// `suffix` field is private, so the body is written as wire bytes; callers
/// put these bytes in a PES data field (before the EDS).
pub fn clut_bytes(page_id: u16, clut_id: u8, entries: &[ClutEntry]) -> Vec<u8> {
    let mut body = vec![clut_id, 0x00];
    for e in entries {
        let flags = (u8::from(e.flag_2bit) << 7)
            | (u8::from(e.flag_4bit) << 6)
            | (u8::from(e.flag_8bit) << 5)
            | u8::from(e.full_range_flag);
        body.extend_from_slice(&[
            e.clut_entry_id,
            flags,
            e.y_value,
            e.cr_value,
            e.cb_value,
            e.t_value,
        ]);
    }
    raw_segment(0x12, page_id, &body)
}

/// An interlaced object (coding method 0, Table 18) for the composition page:
/// `top` lines and `bottom` lines of runs at object depth `d`, its map tables
/// before the lines, and `non_modifying_colour_flag`.
pub fn object_bytes(
    object_id: u16,
    d: PixelDepth,
    map_tables: &[MapTable],
    top: &[&[PixelRun]],
    bottom: &[&[PixelRun]],
    non_modifying_colour: bool,
) -> Vec<u8> {
    let top_field = dvb_subtitle::encode_field(d, top, map_tables).expect("encode top");
    let bottom_field = if bottom.is_empty() {
        Vec::new()
    } else {
        dvb_subtitle::encode_field(d, bottom, &[]).expect("encode bottom")
    };
    let payload = dvb_subtitle::interlaced_payload(&top_field, &bottom_field).expect("payload");
    let mut body = Vec::with_capacity(3 + payload.len());
    body.extend_from_slice(&object_id.to_be_bytes());
    body.push(u8::from(non_modifying_colour) << 1);
    body.extend_from_slice(&payload);
    raw_segment(0x13, COMPOSITION, &body)
}

/// A character-object segment (coding method 1, Table 18).
pub fn character_bytes(object_id: u16, codes: &[u16]) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&object_id.to_be_bytes());
    body.push(0x01 << 2);
    body.push(codes.len() as u8);
    for c in codes {
        body.extend_from_slice(&c.to_be_bytes());
    }
    raw_segment(0x13, COMPOSITION, &body)
}

/// A progressive pixel block object (coding method 2, Table 27).
pub fn progressive_bytes(object_id: u16, width: u16, height: u16, compressed: &[u8]) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&object_id.to_be_bytes());
    body.push(0x02 << 2);
    body.extend_from_slice(&width.to_be_bytes());
    body.extend_from_slice(&height.to_be_bytes());
    body.extend_from_slice(&(compressed.len() as u16).to_be_bytes());
    body.extend_from_slice(compressed);
    raw_segment(0x13, COMPOSITION, &body)
}

/// A CLUT definition segment parsed from [`clut_bytes`] output held in a
/// PES field buffer; the returned segment borrows from `buf`.
pub fn parse_clut_from(buf: &[u8]) -> dvb_subtitle::ClutDefinitionSegment {
    let field = dvb_subtitle::PesDataField::parse(buf).expect("field parses");
    match field.segments.into_iter().next().expect("one segment") {
        AnySegment::ClutDefinition(seg) => seg,
        other => panic!("expected a CLUT definition, got {}", other.name()),
    }
}

/// A `PesDataField` parsed from `bytes`.
pub fn field(bytes: &[u8]) -> dvb_subtitle::PesDataField<'_> {
    dvb_subtitle::PesDataField::parse(bytes).expect("field parses")
}

/// Push one PES into `collector`; returns the display set it completed.
pub fn push(
    collector: &mut dvb_subtitle::decoder::DisplaySetCollector,
    pts: u64,
    bytes: &[u8],
) -> Option<dvb_subtitle::decoder::OwnedDisplaySet> {
    collector.push(pts, &field(bytes))
}

/// Push one PES that must complete a display set.
pub fn completed(
    collector: &mut dvb_subtitle::decoder::DisplaySetCollector,
    pts: u64,
    bytes: &[u8],
) -> dvb_subtitle::decoder::OwnedDisplaySet {
    push(collector, pts, bytes).expect("the push completes a display set")
}
