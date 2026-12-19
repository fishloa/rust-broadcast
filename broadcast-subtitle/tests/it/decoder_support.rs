//! Shared builders for the `events` tests: the DVB display-set construction
//! helpers of `dvb-subtitle`'s decoder tests, kept here as the test module's
//! own support so the crate's public API is exercised end to end.

use broadcast_core::Serialize;
use dvb_subtitle::{
    AnySegment, ClutEntry, DATA_IDENTIFIER, DisplayDefinitionSegment, DisplayWindow,
    END_OF_PES_MARKER, EndOfDisplaySetSegment, MapTable, PageCompositionSegment, PageRegionEntry,
    PageState, PixelDepth, PixelRun, RegionCompositionSegment, RegionDepth,
    RegionLevelOfCompatibility,
};
use dvb_vbi::teletext::encode_hamming_8_4;
use dvb_vbi::{
    DataField, DataUnit, DataUnitId, FRAMING_CODE_EBU, ID_EBU_TELETEXT_SUBTITLE, LineHeader,
    TXT_DATA_BLOCK_LEN, TeletextDataField,
};

/// The composition page of the test service.
pub const COMPOSITION: u16 = 0x0001;
/// The ancillary page of the test service.
pub const ANCILLARY: u16 = 0x0002;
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

/// Full-range BT.601 studio values of the primaries (Table 16).
pub const RED: (u8, u8, u8) = (81, 240, 90);
/// Green primary (Table 16).
pub const GREEN: (u8, u8, u8) = (145, 54, 34);
/// Blue primary (Table 16).
pub const BLUE: (u8, u8, u8) = (41, 110, 240);

/// A full-range CLUT entry with the given T value (alpha = 255 - T).
pub fn opaque(id: u8, d: PixelDepth, rgb: (u8, u8, u8)) -> ClutEntry {
    entry(id, d, rgb.0, rgb.1, rgb.2, 0)
}

/// The DDS of the test display: 1920x1080 (Table 8: size = max + 1) with
/// the window at `(10, 20)`, so a region's absolute position is its PCS
/// address plus the window minimum (§5.1.3).
pub const DISPLAY_WIDTH: u16 = 1920;
/// See [`DISPLAY_WIDTH`].
pub const DISPLAY_HEIGHT: u16 = 1080;
/// Display window minimum, horizontal (§5.1.3).
pub const WINDOW_X: u16 = 10;
/// Display window minimum, vertical (§5.1.3).
pub const WINDOW_Y: u16 = 20;

/// The DDS of the test display (1920x1080 with the window at (10, 20)).
pub fn dds() -> AnySegment<'static> {
    AnySegment::DisplayDefinition(DisplayDefinitionSegment {
        page_id: COMPOSITION,
        dds_version_number: 0,
        reserved: 0,
        display_width: DISPLAY_WIDTH - 1,
        display_height: DISPLAY_HEIGHT - 1,
        window: Some(DisplayWindow {
            horizontal_position_minimum: WINDOW_X,
            horizontal_position_maximum: DISPLAY_WIDTH - 1,
            vertical_position_minimum: WINDOW_Y,
            vertical_position_maximum: DISPLAY_HEIGHT - 1,
        }),
        trailing: Vec::new(),
    })
}

/// A complete acquisition display set: the DDS, a PCS listing one region at
/// `(x, y)` relative to the display window, an RCS with a fill and one
/// object at the region's `(obj_x, obj_y)`, a CLUT and EDS. The interlaced
/// object's top field lines land on region rows 0, 2, 4, ... and its bottom
/// field lines on rows 1, 3, 5, ... (Table 17), so a one-row region is
/// filled by the object's top field alone.
pub fn acquired_set_in(
    entries: &[ClutEntry],
    x: u16,
    y: u16,
    obj_x: u16,
    obj_y: u16,
    time_out: u8,
) -> Vec<u8> {
    let typed = [
        dds(),
        pc(
            COMPOSITION,
            time_out,
            PageState::AcquisitionPoint,
            &[(0, x, y)],
        ),
        region(
            COMPOSITION,
            0,
            2,
            1,
            PixelDepth::Four,
            0,
            Some(0),
            vec![object_ref(1, obj_x, obj_y)],
        ),
        eds(COMPOSITION),
    ];
    let clut = clut_bytes(COMPOSITION, 0, entries);
    let object = object_bytes(
        1,
        PixelDepth::Four,
        &[],
        &[&[run(0, 1), run(1, 1)]],
        &[],
        false,
    );
    pes_bytes(&typed, &[&clut, &object])
}

/// [`acquired_set_in`] with the object at the region's origin.
pub fn acquired_set(entries: &[ClutEntry], x: u16, y: u16, time_out: u8) -> Vec<u8> {
    acquired_set_in(entries, x, y, 0, 0, time_out)
}

/// A display set whose page composition lists no region (a clear).
pub fn clear_set(time_out: u8) -> Vec<u8> {
    pes_bytes(
        &[
            pc(COMPOSITION, time_out, PageState::Normal, &[]),
            eds(COMPOSITION),
        ],
        &[],
    )
}

/// The 42-byte logical page header block for `(magazine, page)` with C4
/// erase, C6 subtitle and optional C10 inhibit (EN 300 706 §9.3.1, Table 2).
pub fn header_block(
    magazine: u8,
    page: u8,
    erase: bool,
    inhibit: bool,
) -> [u8; TXT_DATA_BLOCK_LEN] {
    let mut b = [0u8; TXT_DATA_BLOCK_LEN];
    let mag_field = if magazine == 8 { 0 } else { magazine };
    b[0] = encode_hamming_8_4(mag_field);
    b[1] = encode_hamming_8_4(0);
    b[2] = encode_hamming_8_4(page & 0xF);
    b[3] = encode_hamming_8_4((page >> 4) & 0xF);
    b[4] = encode_hamming_8_4(0);
    b[5] = encode_hamming_8_4(u8::from(erase) << 3);
    b[6] = encode_hamming_8_4(0);
    b[7] = encode_hamming_8_4(1 << 3);
    b[8] = encode_hamming_8_4(u8::from(inhibit) << 3);
    b[9] = encode_hamming_8_4(0);
    for byte in b.iter_mut().skip(10) {
        *byte = broadcast_common::parity::set_odd_parity(b' ');
    }
    b
}

/// The 40 seven-bit codes of a "boxed" subtitle row: two Start Box codes,
/// `text`, two End Box codes (the doubled pair a subtitle page carries, EN
/// 300 706 §12.2 Table 26: Start Box 0/11, End Box 0/10).
pub fn boxed(text: &str) -> Vec<u8> {
    let mut codes = vec![0x0B, 0x0B];
    codes.extend_from_slice(text.as_bytes());
    codes.extend_from_slice(&[0x0A, 0x0A]);
    codes
}

/// A 42-byte logical display-row block (EN 300 706 §9.3.1) from raw 7-bit
/// codes, each written with odd parity (§8.1).
pub fn row_block(magazine: u8, row: u8, codes: &[u8]) -> [u8; TXT_DATA_BLOCK_LEN] {
    assert!((1..=24).contains(&row));
    let mut b = [0u8; TXT_DATA_BLOCK_LEN];
    let mag_field = if magazine == 8 { 0 } else { magazine };
    b[0] = encode_hamming_8_4(mag_field | ((row & 1) << 3));
    b[1] = encode_hamming_8_4(row >> 1);
    for i in 0..40usize {
        let code = codes.get(i).copied().unwrap_or(b' ');
        b[2 + i] = broadcast_common::parity::set_odd_parity(code & 0x7F);
    }
    b
}

/// A teletext data field block wrapped as the wire field (LSB-first bytes,
/// EBU framing code, line header).
pub fn wire_field(block: [u8; TXT_DATA_BLOCK_LEN], line: u8) -> TeletextDataField {
    TeletextDataField {
        header: LineHeader::new(true, line % 24),
        framing_code: FRAMING_CODE_EBU,
        txt_data_block: block.map(u8::reverse_bits),
    }
}

/// A PES data field (EN 301 775 §4.4.1, `data_identifier` 0x10) carrying one
/// teletext data unit (`data_unit_id` 0x03 EBU teletext subtitle, padded to
/// the 0x2C data unit length §4.4.2 requires for the 0x10-0x1F identifier).
pub fn teletext_pes(block: [u8; TXT_DATA_BLOCK_LEN], line: u8) -> Vec<u8> {
    let mut field = DataField::new(
        0x10,
        vec![DataUnit::teletext(
            DataUnitId::from_u8(ID_EBU_TELETEXT_SUBTITLE),
            wire_field(block, line),
        )],
    );
    for unit in &mut field.data_units {
        *unit = unit
            .clone()
            .padded_to(dvb_vbi::TELETEXT_DATA_UNIT_LENGTH)
            .expect("pads");
    }
    field.try_to_bytes().expect("teletext field serializes")
}

/// A PES data field (EN 301 775 §4.4.1, `data_identifier` 0x10) carrying
/// several teletext data units in one field: each block is sent at `line`,
/// every unit padded to the 0x2C data unit length §4.4.2 requires.
pub fn teletext_pes_many(units: &[([u8; TXT_DATA_BLOCK_LEN], u8)]) -> Vec<u8> {
    let mut field = DataField::new(
        0x10,
        units
            .iter()
            .map(|&(block, line)| {
                DataUnit::teletext(
                    DataUnitId::from_u8(ID_EBU_TELETEXT_SUBTITLE),
                    wire_field(block, line),
                )
            })
            .collect(),
    );
    for unit in &mut field.data_units {
        *unit = unit
            .clone()
            .padded_to(dvb_vbi::TELETEXT_DATA_UNIT_LENGTH)
            .expect("pads");
    }
    field.try_to_bytes().expect("teletext field serializes")
}
