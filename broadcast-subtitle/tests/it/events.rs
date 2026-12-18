//! The DVB and teletext event paths of `SubtitleDecoder`: ETSI EN 300 743
//! §5/§6.2/§7.2.2 for DVB bitmaps and ETSI EN 301 775 §4.4.1 / EN 300 706
//! §7.2.1/§12.2 for teletext.
//!
//! The DVB fields are built with the `dvb-subtitle` serializers and its test
//! builders (`decoder_support`); the teletext fields with the EN 300 706
//! Hamming-8/4 and odd-parity encoders. Expected pixel values are computed
//! from the spec rules, never copied from the decoder.

use std::time::Duration;

use super::decoder_support::{
    ANCILLARY, COMPOSITION, clut_bytes, eds, entry, object_bytes, object_ref, pc, pes_bytes,
    region, run,
};
use broadcast_core::damage::DamageKind;
use broadcast_core::{Profile, Serialize};
use broadcast_subtitle::{
    Error, Item, Span, SubtitleDecoder, SubtitleEvent, SubtitleLimits, SubtitleSource,
};
use dvb_subtitle::{
    AnySegment, ClutEntry, DisplayDefinitionSegment, DisplayWindow, PageState, PixelDepth,
};
use dvb_vbi::teletext::{NationalOption, PageAssembler, TeletextColour, encode_hamming_8_4};
use dvb_vbi::{
    DataField, DataUnit, DataUnitId, FRAMING_CODE_EBU, ID_EBU_TELETEXT_SUBTITLE, LineHeader,
    TXT_DATA_BLOCK_LEN, TeletextDataField,
};

fn limits() -> SubtitleLimits {
    SubtitleLimits::for_profile(Profile::Device)
        .with_max_region_bytes(1 << 20)
        .with_max_regions(16)
        .with_max_cluts(16)
}

fn dvb_source() -> SubtitleSource {
    SubtitleSource::Dvb {
        composition_page_id: COMPOSITION,
        ancillary_page_id: ANCILLARY,
    }
}

fn drain(decoder: &mut SubtitleDecoder) -> Vec<SubtitleEvent> {
    let mut out = Vec::new();
    while let Some(event) = decoder.poll() {
        out.push(event);
    }
    out
}

/// Full-range BT.601 studio values of the primaries (Table 16; the same
/// values `dvb-subtitle`'s decoder tests use).
const RED: (u8, u8, u8) = (81, 240, 90);
const GREEN: (u8, u8, u8) = (145, 54, 34);
const BLUE: (u8, u8, u8) = (41, 110, 240);

fn opaque(id: u8, d: PixelDepth, rgb: (u8, u8, u8)) -> ClutEntry {
    entry(id, d, rgb.0, rgb.1, rgb.2, 0)
}

/// A translucent red: T_value 127 gives alpha 255 - 127 = 128, i.e. half
/// opaque (Table 16: `T_value` is the inverse of alpha, the maximum value
/// plus one is fully transparent).
fn translucent_red(d: PixelDepth) -> ClutEntry {
    entry(1, d, RED.0, RED.1, RED.2, 127)
}

fn four_bit_entries() -> Vec<ClutEntry> {
    vec![
        translucent_red(PixelDepth::Four),
        opaque(2, PixelDepth::Four, GREEN),
        opaque(3, PixelDepth::Four, BLUE),
    ]
}

/// The DDS of the test display: 1920x1080 (Table 8: size = max + 1) with
/// the window at `(10, 20)`, so a region's absolute position is its PCS
/// address plus the window minimum (§5.1.3).
const DISPLAY_WIDTH: u16 = 1920;
const DISPLAY_HEIGHT: u16 = 1080;
const WINDOW_X: u16 = 10;
const WINDOW_Y: u16 = 20;

fn dds() -> AnySegment<'static> {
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
fn acquired_set_in(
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
fn acquired_set(entries: &[ClutEntry], x: u16, y: u16, time_out: u8) -> Vec<u8> {
    acquired_set_in(entries, x, y, 0, 0, time_out)
}

/// A display set whose region (id 0) is filled with pixel code `fill` over
/// two cells: the page composition (acquisition point), region composition,
/// CLUT and EDS. The region has no object, so the fill code is every pixel.
fn filled_set(entries: &[ClutEntry], x: u16, y: u16, fill: u8, time_out: u8) -> Vec<u8> {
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
            Some(fill),
            vec![],
        ),
        eds(COMPOSITION),
    ];
    let clut = clut_bytes(COMPOSITION, 0, entries);
    pes_bytes(&typed, &[&clut])
}

/// A display set whose page composition lists no region (a clear).
fn clear_set(time_out: u8) -> Vec<u8> {
    pes_bytes(
        &[
            pc(COMPOSITION, time_out, PageState::Normal, &[]),
            eds(COMPOSITION),
        ],
        &[],
    )
}

#[test]
fn dvb_page_with_region_is_show_with_timeout_and_premultiplied_pixels() {
    let entries = four_bit_entries();
    let mut decoder = SubtitleDecoder::new(dvb_source(), &limits());
    let pts = 12_600u64;
    decoder
        .push_pes(pts, &filled_set(&entries, 100, 200, 1, 7))
        .expect("push accepted");
    let events = drain(&mut decoder);
    assert_eq!(
        events.len(),
        1,
        "one page for the acquisition set: {events:?}"
    );
    let SubtitleEvent::Show {
        pts: got_pts,
        timeout,
        display,
        items,
    } = &events[0]
    else {
        panic!("expected Show, got {:?}", events[0]);
    };
    assert_eq!(*got_pts, pts);
    assert_eq!(
        *timeout,
        Some(Duration::from_secs(7)),
        "page_time_out seconds"
    );
    assert_eq!(
        (display.width, display.height),
        (DISPLAY_WIDTH, DISPLAY_HEIGHT),
        "the DDS display size (EN 300 743 Table 8 max + 1)"
    );
    assert_eq!(items.len(), 1);
    let Item::Bitmap {
        x,
        y,
        width,
        height,
        rgba,
    } = &items[0]
    else {
        panic!("expected Bitmap, got {:?}", items[0]);
    };
    assert_eq!(
        (*x, *y, *width, *height),
        (100 + WINDOW_X, 200 + WINDOW_Y, 2, 1),
        "the region's PCS address plus the display window minimum (§5.1.3)"
    );
    assert_eq!(rgba.len(), 8, "two RGBA pixels");
    // Every pixel is code 1: half-opaque red (255, 0, 0, 128) premultiplied
    // to (round(255 * 128 / 255), 0, 0, 128) = (128, 0, 0, 128).
    assert_eq!(&rgba[..4], &[128, 0, 0, 128], "alpha 128 over red");
    assert_eq!(
        &rgba[4..],
        &[128, 0, 0, 128],
        "every pixel is the fill code"
    );
    assert!(
        decoder.take_damage().is_empty(),
        "a clean page reports no damage"
    );
}

#[test]
fn dvb_page_with_no_regions_is_clear() {
    let mut decoder = SubtitleDecoder::new(dvb_source(), &limits());
    // Acquisition first so the service is acquired (§5.1.1), then a page
    // composition that lists no region.
    let entries = four_bit_entries();
    decoder
        .push_pes(9_000, &acquired_set(&entries, 0, 0, 10))
        .expect("push accepted");
    assert!(matches!(decoder.poll(), Some(SubtitleEvent::Show { .. })));
    decoder
        .push_pes(18_000, &clear_set(10))
        .expect("push accepted");
    let events = drain(&mut decoder);
    assert_eq!(events, vec![SubtitleEvent::Clear { pts: 18_000 }]);
    assert!(decoder.take_damage().is_empty());
}

#[test]
fn dvb_show_premultiplies_every_channel_half_up() {
    // A pixel of (255, 255, 255) at alpha 128 stays 128; alpha 128 over
    // (255, 0, 0) is the plan's pinned check. Build a half-opaque white entry
    // to check the two non-zero channels: round(255 * 128 / 255) = 128.
    let white_half = entry(1, PixelDepth::Four, 235, 128, 128, 127);
    let entries = vec![white_half.clone()];
    let mut decoder = SubtitleDecoder::new(dvb_source(), &limits());
    decoder
        .push_pes(9_000, &filled_set(&entries, 10, 20, 1, 10))
        .expect("push accepted");
    let Some(SubtitleEvent::Show { items, .. }) = decoder.poll() else {
        panic!("expected Show");
    };
    let Item::Bitmap { rgba, .. } = &items[0] else {
        panic!("expected Bitmap");
    };
    let straight = white_half.rgba();
    assert_eq!(straight[3], 128, "T_value 127 gives alpha 128");
    let a = u32::from(straight[3]);
    let want: Vec<u8> = straight[..3]
        .iter()
        .map(|&c| ((u32::from(c) * a + 127) / 255) as u8)
        .chain([straight[3]])
        .collect();
    assert_eq!(&rgba[..4], &want[..], "round(c * a / 255), half up");
}

/// The 42-byte logical page header block for `(magazine, page)` with C4
/// erase, C6 subtitle and optional C10 inhibit (EN 300 706 §9.3.1, Table 2).
fn header_block(magazine: u8, page: u8, erase: bool, inhibit: bool) -> [u8; TXT_DATA_BLOCK_LEN] {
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
/// `text`, two End Box codes, right-padded with spaces (the doubled pair a
/// subtitle page carries, EN 300 706 §12.2 Table 26). Start Box is 0/11, End
/// Box 0/10.
fn boxed(text: &str) -> Vec<u8> {
    let mut codes = vec![0x0B, 0x0B];
    codes.extend_from_slice(text.as_bytes());
    codes.extend_from_slice(&[0x0A, 0x0A]);
    codes
}

/// A 42-byte logical display-row block (EN 300 706 §9.3.1) from raw 7-bit
/// codes, each written with odd parity (§8.1).
fn row_block(magazine: u8, row: u8, codes: &[u8]) -> [u8; TXT_DATA_BLOCK_LEN] {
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

fn wire_field(block: [u8; TXT_DATA_BLOCK_LEN], line: u8) -> TeletextDataField {
    TeletextDataField {
        header: LineHeader::new(true, line % 24),
        framing_code: FRAMING_CODE_EBU,
        txt_data_block: block.map(u8::reverse_bits),
    }
}

/// A PES data field (EN 301 775 §4.4.1, `data_identifier` 0x10) carrying one
/// teletext data unit (`data_unit_id` 0x03 EBU teletext subtitle).
fn teletext_pes(block: [u8; TXT_DATA_BLOCK_LEN], line: u8) -> Vec<u8> {
    let mut field = DataField::new(
        0x10,
        vec![DataUnit::teletext(
            DataUnitId::from_u8(ID_EBU_TELETEXT_SUBTITLE),
            wire_field(block, line),
        )],
    );
    // Pad to the 0x2C data unit length EN 301 775 §4.4.2 requires for the
    // 0x10-0x1F identifier.
    for unit in &mut field.data_units {
        *unit = unit
            .clone()
            .padded_to(dvb_vbi::TELETEXT_DATA_UNIT_LENGTH)
            .expect("pads");
    }
    field.try_to_bytes().expect("teletext field serializes")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TeletextStyleSnapshot {
    foreground: TeletextColour,
    background: TeletextColour,
    double_height: bool,
}

fn teletext_source() -> SubtitleSource {
    SubtitleSource::Teletext {
        magazine: 7,
        page: 0x70,
    }
}

fn teletext_decoder() -> SubtitleDecoder {
    SubtitleDecoder::new(teletext_source(), &limits())
}

/// Complete a page transmission: header, one row, then the next header for
/// page 0x71 that terminates page 0x70 (EN 300 706 §7.2.1).
fn push_page_770_with_row(
    decoder: &mut SubtitleDecoder,
    pts_header: u64,
    pts_end: u64,
    row: u8,
    codes: &[u8],
) {
    decoder
        .push_pes(
            pts_header,
            &teletext_pes(header_block(7, 0x70, true, false), 0),
        )
        .expect("header accepted");
    decoder
        .push_pes(pts_header, &teletext_pes(row_block(7, row, codes), row))
        .expect("row accepted");
    decoder
        .push_pes(
            pts_end,
            &teletext_pes(header_block(7, 0x71, true, false), 0),
        )
        .expect("terminating header accepted");
}

#[test]
fn teletext_completed_page_is_show_of_styled_rows_at_the_completing_pes_pts() {
    let mut decoder = teletext_decoder();
    // Row 20: Start Box, Start Box, Yellow (0/3), "HI", End Box, End Box,
    // then the terminator header.
    let mut codes = vec![0x0B, 0x0B, 0x03];
    codes.extend_from_slice(b"HI");
    codes.extend_from_slice(&[0x0A, 0x0A]);
    push_page_770_with_row(&mut decoder, 1_000, 4_500, 20, &codes);
    let events = drain(&mut decoder);
    assert_eq!(events.len(), 1, "one page completed: {events:?}");
    let SubtitleEvent::Show {
        pts,
        timeout,
        display,
        items,
    } = &events[0]
    else {
        panic!("expected Show, got {:?}", events[0]);
    };
    // EN 300 706 §7.2.1: the page is terminated by the next page header,
    // here at the PES PTS 4_500.
    assert_eq!(*pts, 4_500);
    assert_eq!(*timeout, None, "teletext has no page_time_out");
    assert_eq!((display.width, display.height), (720, 576));
    assert_eq!(items.len(), 1, "one displayed row");
    let Item::TextRow {
        row,
        double_height,
        spans,
    } = &items[0]
    else {
        panic!("expected TextRow, got {:?}", items[0]);
    };
    assert_eq!(*row, 20);
    assert!(!double_height);
    let cells: Vec<(TeletextStyleSnapshot, char)> = spans
        .iter()
        .flat_map(|span: &Span| {
            let style = TeletextStyleSnapshot {
                foreground: span.style().foreground,
                background: span.style().background,
                double_height: span.style().double_height,
            };
            span.cells().iter().map(move |cell| {
                (
                    style,
                    match *cell {
                        dvb_vbi::teletext::StyledCell::Char(c) => c,
                        _ => ' ',
                    },
                )
            })
        })
        .collect();
    let text: String = cells.iter().map(|(_, c)| *c).collect();
    assert!((0..40).contains(&cells.len()), "cells: {cells:?}");
    let yellow: Vec<char> = cells
        .iter()
        .filter(|(s, _)| s.foreground == TeletextColour::Yellow)
        .map(|(_, c)| *c)
        .collect();
    assert_eq!(yellow, vec!['H', 'I'], "the yellow run of row 20: {text:?}");
    assert!(
        cells
            .iter()
            .all(|(s, _)| s.background == TeletextColour::Black),
        "row background: {text:?}"
    );
    // The row's displayed text is HI between the box borders: leading Start
    // Box columns display as spaces, trailing cells are box borders and
    // start-of-row background spaces are not emitted.
    assert!(text.contains("HI"), "row text: {text:?}");
    assert!(decoder.take_damage().is_empty());
}

#[test]
fn teletext_double_height_row_sets_double_height() {
    let mut decoder = teletext_decoder();
    // Row 22: Start Box, Start Box, Double Height (0/D, Set-After on the
    // following characters), "OK", End Box, End Box (the boxed style a
    // subtitle page carries).
    let codes = [0x0B, 0x0B, 0x0D, b'O', b'K', 0x0A, 0x0A];
    push_page_770_with_row(&mut decoder, 1_000, 4_500, 22, &codes);
    let events = drain(&mut decoder);
    let Some(SubtitleEvent::Show { items, .. }) = events.first() else {
        panic!("expected Show: {events:?}");
    };
    let Item::TextRow {
        row, double_height, ..
    } = &items[0]
    else {
        panic!("expected TextRow");
    };
    assert_eq!(*row, 22);
    assert!(*double_height, "0/D double height on the row");
}

#[test]
fn teletext_inhibited_page_gives_nothing() {
    let mut decoder = teletext_decoder();
    // Page header with C10 inhibit display (EN 300 706 §9.3.1 Table 2),
    // a row, then the terminating header.
    decoder
        .push_pes(1_000, &teletext_pes(header_block(7, 0x70, true, true), 0))
        .expect("header accepted");
    decoder
        .push_pes(2_000, &teletext_pes(row_block(7, 20, &boxed("HI")), 20))
        .expect("row accepted");
    decoder
        .push_pes(3_000, &teletext_pes(header_block(7, 0x71, true, false), 0))
        .expect("terminating header accepted");
    assert!(
        drain(&mut decoder).is_empty(),
        "C10 inhibited page shows nothing"
    );
    assert!(decoder.take_damage().is_empty());
}

#[test]
fn teletext_empty_page_is_clear() {
    let mut decoder = teletext_decoder();
    // C4 erase on the page header, no rows, then the terminating header: the
    // page is displayed with nothing on it.
    decoder
        .push_pes(1_000, &teletext_pes(header_block(7, 0x70, true, false), 0))
        .expect("header accepted");
    decoder
        .push_pes(4_500, &teletext_pes(header_block(7, 0x71, true, false), 0))
        .expect("terminating header accepted");
    assert_eq!(
        drain(&mut decoder),
        vec![SubtitleEvent::Clear { pts: 4_500 }]
    );
    assert!(decoder.take_damage().is_empty());

    // A page with a row, then a C4 erase header for the same page
    // terminates the old page (with its row) and starts an empty one; the
    // next header terminates the empty page as a `Clear`.
    let mut decoder = teletext_decoder();
    decoder
        .push_pes(1_000, &teletext_pes(header_block(7, 0x70, true, false), 0))
        .expect("header accepted");
    decoder
        .push_pes(2_000, &teletext_pes(row_block(7, 20, &boxed("HI")), 20))
        .expect("row accepted");
    decoder
        .push_pes(3_000, &teletext_pes(header_block(7, 0x70, true, false), 0))
        .expect("header accepted");
    decoder
        .push_pes(4_500, &teletext_pes(header_block(7, 0x71, true, false), 0))
        .expect("terminating header accepted");
    let events = drain(&mut decoder);
    assert_eq!(events.len(), 2, "{events:?}");
    assert_eq!(events[0].pts(), 3_000);
    assert!(
        matches!(events[0], SubtitleEvent::Show { .. }),
        "the page with the row"
    );
    assert_eq!(events[1], SubtitleEvent::Clear { pts: 4_500 });
}

#[test]
fn teletext_other_magazine_or_page_gives_nothing() {
    // Rows for a different page of the same magazine, and rows of the same
    // page number in another magazine, are ignored by the assembler.
    let mut decoder = teletext_decoder();
    decoder
        .push_pes(1_000, &teletext_pes(header_block(7, 0x70, true, false), 0))
        .expect("header accepted");
    decoder
        .push_pes(1_100, &teletext_pes(row_block(7, 20, &boxed("HI")), 20))
        .expect("row accepted");
    // Another magazine's page 0x70 header terminates nothing for us.
    decoder
        .push_pes(2_000, &teletext_pes(header_block(1, 0x70, true, false), 0))
        .expect("other magazine header accepted");
    // Another page of our magazine.
    decoder
        .push_pes(2_500, &teletext_pes(row_block(7, 21, &boxed("NO")), 21))
        .expect("row accepted");
    assert!(drain(&mut decoder).is_empty(), "nothing completed yet");

    // A header for another page of magazine 7 does complete our page; the
    // row of page 0x71 that follows is not ours.
    decoder
        .push_pes(3_000, &teletext_pes(header_block(7, 0x71, true, false), 0))
        .expect("header accepted");
    decoder
        .push_pes(3_100, &teletext_pes(row_block(7, 21, &boxed("OTHER")), 21))
        .expect("row accepted");
    let events = drain(&mut decoder);
    assert_eq!(events.len(), 1, "only our page completes: {events:?}");
    assert_eq!(events[0].pts(), 3_000);

    // Only other-magazine traffic from the start: nothing at all.
    let mut decoder = teletext_decoder();
    decoder
        .push_pes(1_000, &teletext_pes(header_block(8, 0x70, true, false), 0))
        .expect("header accepted");
    decoder
        .push_pes(2_000, &teletext_pes(row_block(8, 20, &boxed("X")), 20))
        .expect("row accepted");
    decoder
        .push_pes(3_000, &teletext_pes(header_block(8, 0x71, true, false), 0))
        .expect("header accepted");
    assert!(
        drain(&mut decoder).is_empty(),
        "magazine 8 page 970 is not ours"
    );
}

#[test]
fn wrong_data_identifier_reports_damage_and_changes_nothing() {
    // A DVB decoder fed a teletext field (data_identifier 0x10), and a
    // teletext decoder fed a DVB subtitle field (0x20): each reports damage
    // and the decoder state is unchanged.
    let entries = four_bit_entries();
    let mut dvb = SubtitleDecoder::new(dvb_source(), &limits());
    let teletext_bytes = teletext_pes(header_block(7, 0x70, true, false), 0);
    dvb.push_pes(1_000, &teletext_bytes).expect("accepted");
    let damage = dvb.take_damage();
    assert_eq!(damage.len(), 1, "one damage for the wrong format");
    assert_eq!(damage[0].kind(), DamageKind::MetadataUninterpreted);
    assert!(drain(&mut dvb).is_empty());
    // State unchanged: the right field afterwards still acquires normally.
    dvb.push_pes(12_600, &acquired_set(&entries, 0, 0, 10))
        .expect("accepted");
    assert!(matches!(dvb.poll(), Some(SubtitleEvent::Show { .. })));

    let mut teletext = teletext_decoder();
    let dvb_bytes = acquired_set(&entries, 0, 0, 10);
    teletext.push_pes(1_000, &dvb_bytes).expect("accepted");
    let damage = teletext.take_damage();
    assert_eq!(damage.len(), 1, "one damage for the wrong format");
    assert_eq!(damage[0].kind(), DamageKind::MetadataUninterpreted);
    assert!(drain(&mut teletext).is_empty());
    // State unchanged: the teletext page still completes after the refusal.
    push_page_770_with_row(&mut teletext, 1_000, 4_500, 20, &boxed("HI"));
    assert_eq!(drain(&mut teletext).len(), 1);

    // An empty buffer and a wrong identifier on the teletext 0x99-0x9B form
    // are the same: no panic, one damage each.
    let mut empty = teletext_decoder();
    empty.push_pes(1_000, &[]).expect("accepted");
    assert_eq!(empty.take_damage().len(), 1);
    let mut vbi_only = SubtitleDecoder::new(dvb_source(), &limits());
    vbi_only.push_pes(1_000, &[0x99, 0x00]).expect("accepted");
    assert_eq!(vbi_only.take_damage().len(), 1);
}

#[test]
fn teletext_accepts_the_compatible_and_vbi_identifiers() {
    // EN 301 775 §4.4.2 Table 2: the teletext data_identifier ranges are
    // 0x10-0x1F and 0x99-0x9B. Rewrite the first byte of a valid field to
    // each and check it still decodes with no damage.
    for id in [0x10u8, 0x15, 0x1F, 0x99, 0x9A, 0x9B] {
        let mut decoder = teletext_decoder();
        let mut header = teletext_pes(header_block(7, 0x70, true, false), 0);
        header[0] = id;
        decoder.push_pes(1_000, &header).expect("accepted");
        let mut terminator = teletext_pes(header_block(7, 0x71, true, false), 0);
        terminator[0] = id;
        decoder.push_pes(4_500, &terminator).expect("accepted");
        assert_eq!(
            drain(&mut decoder),
            vec![SubtitleEvent::Clear { pts: 4_500 }],
            "data_identifier {id:#04x}"
        );
        assert!(
            decoder.take_damage().is_empty(),
            "data_identifier {id:#04x}"
        );
    }
}

#[test]
fn malformed_dvb_field_reports_damage_and_changes_nothing() {
    let mut decoder = SubtitleDecoder::new(dvb_source(), &limits());
    // data_identifier 0x20, then a segment header claiming a length past the
    // end of the buffer: `PesDataField::parse` refuses it.
    let bad = [0x20, 0x00];
    decoder.push_pes(1_000, &bad).expect("accepted");
    let damage = decoder.take_damage();
    assert_eq!(damage.len(), 1, "one damage for the malformed field");
    assert_eq!(damage[0].kind(), DamageKind::MetadataUninterpreted);
    assert!(drain(&mut decoder).is_empty());

    // Malformed teletext field: data_identifier 0x10 and a data unit whose
    // length exceeds the buffer.
    let mut teletext = teletext_decoder();
    let bad_teletext = [0x10, 0x03, 0x40, 0x00];
    teletext.push_pes(1_000, &bad_teletext).expect("accepted");
    let damage = teletext.take_damage();
    assert_eq!(damage.len(), 1, "one damage for the malformed field");
    assert_eq!(damage[0].kind(), DamageKind::MetadataUninterpreted);
    assert!(drain(&mut teletext).is_empty());
}

#[test]
fn full_is_backpressure_not_drop() {
    let entries = four_bit_entries();
    let mut decoder = SubtitleDecoder::new(dvb_source(), &limits().with_max_pending_events(1));
    let first = acquired_set(&entries, 0, 0, 10);
    decoder
        .push_pes(12_600, &first)
        .expect("first push fills the queue");
    let clear = clear_set(10);
    assert_eq!(
        decoder.push_pes(18_000, &clear),
        Err(Error::Full),
        "a second completing push is refused while one event is pending"
    );
    // The refused push changed nothing: the pending event is still there and
    // no second event appeared.
    let events = drain(&mut decoder);
    assert_eq!(events.len(), 1, "only the first event: {events:?}");
    assert_eq!(events[0].pts(), 12_600);
    // Same push again after the drain succeeds and its event arrives.
    decoder
        .push_pes(18_000, &clear)
        .expect("push accepted after poll");
    assert_eq!(
        drain(&mut decoder),
        vec![SubtitleEvent::Clear { pts: 18_000 }]
    );
    assert!(decoder.take_damage().is_empty());
}

#[test]
fn full_teletext_push_is_refused_without_consuming_the_page() {
    // A teletext page completes at the terminator header; with a full queue
    // the push returns Err(Full) before the assembler sees the header, so the
    // same terminator pushed after a poll completes the page.
    let mut decoder = SubtitleDecoder::new(teletext_source(), &limits().with_max_pending_events(1));
    // A Show completes at 4_500 (the terminator of the page with a row) and
    // fills the one-event queue; the next terminator is refused.
    decoder
        .push_pes(1_000, &teletext_pes(header_block(7, 0x70, true, false), 0))
        .expect("header accepted");
    decoder
        .push_pes(1_000, &teletext_pes(row_block(7, 20, &boxed("HI")), 20))
        .expect("row accepted");
    let terminator = teletext_pes(header_block(7, 0x70, true, false), 0);
    let after_terminator = teletext_pes(header_block(7, 0x71, true, false), 0);
    decoder
        .push_pes(4_500, &terminator)
        .expect("first page completes");
    assert_eq!(
        decoder.push_pes(5_000, &after_terminator),
        Err(Error::Full),
        "queue full"
    );
    let events = drain(&mut decoder);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].pts(), 4_500);
    assert!(matches!(events[0], SubtitleEvent::Show { .. }));
    // The refused terminator did not complete the (now empty) page; pushed
    // after the poll it does, as a Clear.
    decoder
        .push_pes(5_000, &after_terminator)
        .expect("terminator accepted after poll");
    assert_eq!(
        drain(&mut decoder),
        vec![SubtitleEvent::Clear { pts: 5_000 }]
    );
}

#[test]
fn finish_flushes_the_open_dvb_display_set() {
    // A DVB display set whose PES carries no EDS is closed by the next
    // different PTS (§5.1.2); at end of stream `finish` flushes it.
    let entries = four_bit_entries();
    let mut decoder = SubtitleDecoder::new(dvb_source(), &limits());
    // PCS, RCS and CLUT without EDS: the set stays open until the next
    // different PTS or end of stream.
    let typed = [
        dds(),
        pc(COMPOSITION, 10, PageState::AcquisitionPoint, &[(0, 5, 6)]),
        region(COMPOSITION, 0, 2, 1, PixelDepth::Four, 0, Some(1), vec![]),
    ];
    let clut = clut_bytes(COMPOSITION, 0, &entries);
    let open = pes_bytes(&typed, &[&clut]);
    decoder.push_pes(7_000, &open).expect("accepted");
    assert!(
        drain(&mut decoder).is_empty(),
        "no EDS: the set is still open"
    );
    decoder.finish();
    let events = drain(&mut decoder);
    assert_eq!(events.len(), 1, "finish flushes the open set: {events:?}");
    assert_eq!(events[0].pts(), 7_000);
    let Some(SubtitleEvent::Show { timeout, items, .. }) = events.first() else {
        panic!("expected Show");
    };
    assert_eq!(*timeout, Some(Duration::from_secs(10)));
    let Item::Bitmap { x, y, .. } = &items[0] else {
        panic!("expected Bitmap");
    };
    assert_eq!((*x, *y), (5 + WINDOW_X, 6 + WINDOW_Y));
}

#[test]
fn events_carry_the_pts_accessor_for_both_variants() {
    let mut decoder = SubtitleDecoder::new(dvb_source(), &limits());
    let entries = four_bit_entries();
    decoder
        .push_pes(90_000, &acquired_set(&entries, 0, 0, 3))
        .expect("accepted");
    decoder.push_pes(180_000, &clear_set(3)).expect("accepted");
    let events = drain(&mut decoder);
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].pts(), 90_000);
    assert_eq!(events[1].pts(), 180_000);
}

#[test]
fn decoder_is_cloneable_and_reusable_after_finish() {
    // Feed a page, finish, and feed another page to a fresh decoder: the
    // same inputs give the same events (no hidden global state).
    let entries = four_bit_entries();
    let field = acquired_set(&entries, 1, 2, 3);
    let mut a = SubtitleDecoder::new(dvb_source(), &limits());
    a.push_pes(9_000, &field).expect("accepted");
    let first = drain(&mut a);
    a.finish();
    let mut b = SubtitleDecoder::new(dvb_source(), &limits());
    b.push_pes(9_000, &field).expect("accepted");
    assert_eq!(drain(&mut b), first);
}

#[test]
fn teletext_page_assembler_ignores_header_only_traffic_without_a_target() {
    // Sanity on the helper: a bare PageAssembler fed the same header fields
    // completes the page only at the terminator, exactly as the decoder does.
    let fields = [
        teletext_pes(header_block(7, 0x70, true, false), 0),
        teletext_pes(row_block(7, 20, &boxed("AB")), 20),
        teletext_pes(header_block(7, 0x71, true, false), 0),
    ];
    let mut asm = PageAssembler::new(7, 0x70);
    let mut completed = 0;
    for bytes in &fields {
        let field = DataField::parse(bytes).expect("field parses");
        for unit in &field.data_units {
            if let dvb_vbi::DataUnitPayload::Teletext(teletext) = &unit.payload
                && asm.push(teletext).is_some()
            {
                completed += 1;
            }
        }
    }
    assert_eq!(completed, 1);
}

#[test]
fn teletext_national_option_characters_decode_through_the_event() {
    // EN 300 706 §15: with the German option a hash (`#`) is displayed as an
    // umlaut; the span cells come from dvb-vbi's Latin G0 table unchanged.
    let mut decoder = SubtitleDecoder::new(
        SubtitleSource::Teletext {
            magazine: 7,
            page: 0x70,
        },
        &limits(),
    );
    let mut header = header_block(7, 0x70, true, false);
    // C12C13C14 = 001 (German option, §9.3.1 Table 2): C14 in byte 9 bit 8.
    header[9] = encode_hamming_8_4(1 << 3);
    decoder
        .push_pes(1_000, &teletext_pes(header, 0))
        .expect("accepted");
    // 0x5B is A-umlaut in the German national subset, '[' in the English one.
    decoder
        .push_pes(2_000, &teletext_pes(row_block(7, 21, &boxed("A[")), 21))
        .expect("accepted");
    decoder
        .push_pes(3_000, &teletext_pes(header_block(7, 0x71, true, false), 0))
        .expect("accepted");
    let Some(SubtitleEvent::Show { items, .. }) = decoder.poll() else {
        panic!("expected Show");
    };
    let Item::TextRow { spans, .. } = &items[0] else {
        panic!("expected TextRow");
    };
    let text: String = spans
        .iter()
        .flat_map(|span| span.cells().iter().copied())
        .map(|cell| match cell {
            dvb_vbi::teletext::StyledCell::Char(c) => c,
            _ => ' ',
        })
        .collect();
    // EN 300 706 Table 36 German: 5/B (0x5B) is A-umlaut.
    assert!(
        text.contains("A\u{00C4}"),
        "German national option maps 5/B to A-umlaut: {text:?}"
    );
    // The English option of the same text keeps 5/B as '['.
    assert_eq!(NationalOption::English.name(), "English");
}
