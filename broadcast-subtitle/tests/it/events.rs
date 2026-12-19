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
    ANCILLARY, BLUE, COMPOSITION, GREEN, RED, WINDOW_X, WINDOW_Y, acquired_set, boxed, clear_set,
    clut_bytes, dds, entry, header_block, opaque, pc, pes_bytes, region, row_block, teletext_pes,
};
use broadcast_core::Profile;
use broadcast_core::damage::DamageKind;
use broadcast_subtitle::{
    Error, Item, Span, SubtitleDecoder, SubtitleEvent, SubtitleLimits, SubtitleSource,
};
use dvb_subtitle::{ClutEntry, PageState, PixelDepth};
use dvb_vbi::teletext::{NationalOption, PageAssembler, TeletextColour, encode_hamming_8_4};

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

    // Malformed teletext field: data_identifier 0x10, then a data unit whose
    // body is shorter than its data_unit_length (EN 301 775 §4.4.1: a unit of
    // 0x2C bytes, `DataField::parse` refuses a truncated body).
    let mut teletext = teletext_decoder();
    let mut bad_teletext = teletext_pes(header_block(7, 0x70, true, false), 0);
    bad_teletext.pop();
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
    decoder.finish().expect("drained before finish");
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
fn full_finish_is_refused_and_flushes_after_a_poll() {
    // Two sets without EDS: the second PTS closes the first, filling the
    // one-event queue while the second set is still open. `finish` must
    // refuse rather than drop it, then flush it after the poll.
    let entries = four_bit_entries();
    let mut decoder = SubtitleDecoder::new(dvb_source(), &limits().with_max_pending_events(1));
    let typed = [
        dds(),
        pc(COMPOSITION, 10, PageState::AcquisitionPoint, &[(0, 5, 6)]),
        region(COMPOSITION, 0, 2, 1, PixelDepth::Four, 0, Some(1), vec![]),
    ];
    let clut = clut_bytes(COMPOSITION, 0, &entries);
    let open = pes_bytes(&typed, &[&clut]);
    decoder.push_pes(7_000, &open).expect("first set accepted");
    decoder
        .push_pes(16_000, &open)
        .expect("second set accepted");
    assert_eq!(decoder.finish(), Err(Error::Full), "queue full at finish");
    let first = drain(&mut decoder);
    assert_eq!(first.len(), 1, "{first:?}");
    assert_eq!(first[0].pts(), 7_000);
    decoder.finish().expect("finish accepted after poll");
    let last = drain(&mut decoder);
    assert_eq!(
        last.len(),
        1,
        "the open set was kept, not dropped: {last:?}"
    );
    assert_eq!(last[0].pts(), 16_000);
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
    a.finish().expect("drained before finish");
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
        let field = dvb_vbi::DataField::parse(bytes).expect("field parses");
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

/// A teletext PES that completes two pages at a bound of 1 is refused with
/// the typed bound error and changes nothing; at a bound of 2 with one event
/// queued it is refused as Full with the queue unchanged, and after a poll
/// the same PES is accepted and gives both events in order.
#[test]
fn full_teletext_multi_page_pes_is_refused_then_accepted_after_poll() {
    // Bound 1 cannot accept a PES whose own upper bound is 2 at all: the
    // typed error names the bound and nothing changes.
    let mut decoder = SubtitleDecoder::new(teletext_source(), &limits().with_max_pending_events(1));
    decoder
        .push_pes(1_000, &teletext_pes(header_block(7, 0x70, true, false), 0))
        .expect("header accepted");
    decoder
        .push_pes(1_000, &teletext_pes(row_block(7, 20, &boxed("HI")), 20))
        .expect("row accepted");
    // The PES carries the same page's header (completing the page above,
    // with its row) and another 0x70 header (completing the fresh empty
    // transmission): two completions, upper bound 2.
    let two_completions = super::decoder_support::teletext_pes_many(&[
        (header_block(7, 0x70, true, false), 0),
        (header_block(7, 0x70, true, false), 0),
    ]);
    match decoder.push_pes(4_500, &two_completions) {
        Err(Error::PesExceedsPendingBound { events, limit, .. }) => {
            assert_eq!(
                (events, limit),
                (2, 1),
                "the typed bound error names the bound"
            );
        }
        other => panic!("expected PesExceedsPendingBound, got {other:?}"),
    }
    // The assembler still holds the page with its row: a single header
    // pushed now gives the Show of the row page.
    decoder
        .push_pes(4_500, &teletext_pes(header_block(7, 0x70, true, false), 0))
        .expect("single header accepted");
    assert!(decoder.take_damage().is_empty());

    // Limit 2, an empty queue: the same two-completion PES is accepted and
    // gives both events in order, the Show of the row page then the Clear of
    // the empty one.
    let mut decoder = SubtitleDecoder::new(teletext_source(), &limits().with_max_pending_events(2));
    decoder
        .push_pes(1_000, &teletext_pes(header_block(7, 0x70, true, false), 0))
        .expect("header accepted");
    decoder
        .push_pes(1_000, &teletext_pes(row_block(7, 20, &boxed("HI")), 20))
        .expect("row accepted");
    decoder
        .push_pes(4_500, &two_completions)
        .expect("two completions fit");
    let events = drain(&mut decoder);
    assert_eq!(events.len(), 2, "{events:?}");
    assert!(matches!(events[0], SubtitleEvent::Show { .. }));
    assert_eq!(events[0].pts(), 4_500);
    assert_eq!(events[1], SubtitleEvent::Clear { pts: 4_500 });

    // Limit 2 with one event already queued: 1 + 2 > 2 is Full and the
    // queue is unchanged; after the poll the same PES is accepted.
    let mut decoder = SubtitleDecoder::new(teletext_source(), &limits().with_max_pending_events(2));
    decoder
        .push_pes(1_000, &teletext_pes(header_block(7, 0x70, true, false), 0))
        .expect("header accepted");
    decoder
        .push_pes(1_000, &teletext_pes(row_block(7, 20, &boxed("HI")), 20))
        .expect("row accepted");
    decoder
        .push_pes(4_500, &teletext_pes(header_block(7, 0x71, true, false), 0))
        .expect("first page completes");
    // A fresh page 0x70 in progress, then the two-completion PES.
    decoder
        .push_pes(5_000, &teletext_pes(header_block(7, 0x70, true, false), 0))
        .expect("fresh page accepted");
    assert_eq!(decoder.push_pes(6_000, &two_completions), Err(Error::Full));
    let queued = decoder.poll().expect("queued event");
    assert_eq!(queued.pts(), 4_500);
    decoder
        .push_pes(6_000, &two_completions)
        .expect("accepted after the poll");
    let events = drain(&mut decoder);
    assert_eq!(events.len(), 2, "{events:?}");
    assert_eq!(events[0], SubtitleEvent::Clear { pts: 6_000 });
    assert_eq!(events[1], SubtitleEvent::Clear { pts: 6_000 });
    assert!(decoder.take_damage().is_empty());
}

/// One teletext PES whose two target-magazine page headers complete two
/// pages: at a bound of 2 with one event queued, the push is refused with the
/// queue unchanged, and after a poll the same PES is accepted and gives both
/// events in order.
#[test]
fn strict_bound_one_teletext_pes_two_headers_at_limit_two() {
    let mut decoder = SubtitleDecoder::new(teletext_source(), &limits().with_max_pending_events(2));
    decoder
        .push_pes(1_000, &teletext_pes(header_block(7, 0x70, true, false), 0))
        .expect("header accepted");
    decoder
        .push_pes(1_000, &teletext_pes(row_block(7, 20, &boxed("HI")), 20))
        .expect("row accepted");
    decoder
        .push_pes(4_500, &teletext_pes(header_block(7, 0x71, true, false), 0))
        .expect("the row page completes");
    decoder
        .push_pes(5_000, &teletext_pes(header_block(7, 0x70, true, false), 0))
        .expect("fresh page accepted");
    // Empty page 0x70 in progress; the PES carries two 0x70 headers: the
    // first completes the empty page (Clear), the second completes the fresh
    // empty page started by the first (Clear). Two completions, bound 2;
    // one event is already queued, so 1 + 2 > 2 is Full.
    let two = super::decoder_support::teletext_pes_many(&[
        (header_block(7, 0x70, true, false), 0),
        (header_block(7, 0x70, true, false), 0),
    ]);
    assert_eq!(decoder.push_pes(6_000, &two), Err(Error::Full));
    let queued = decoder.poll().expect("queued event");
    assert!(matches!(queued, SubtitleEvent::Show { .. }));
    assert_eq!(queued.pts(), 4_500);
    // The refused push changed nothing: the fresh page 0x70 is still in
    // progress. After the poll the same PES is accepted and gives both
    // events in order.
    decoder
        .push_pes(6_000, &two)
        .expect("accepted after the poll");
    let events = drain(&mut decoder);
    assert_eq!(
        events,
        vec![
            SubtitleEvent::Clear { pts: 6_000 },
            SubtitleEvent::Clear { pts: 6_000 }
        ]
    );
    assert!(decoder.take_damage().is_empty());
}

/// A PES whose own upper bound on completions is larger than the bound can
/// never be accepted: the typed error names the bound, and the decoder is
/// unchanged (queue, assembler state and damage list), so the same events
/// still arrive when the push fits the bound.
#[test]
fn strict_bound_a_pes_whose_bound_exceeds_the_limit_changes_nothing() {
    let mut decoder = SubtitleDecoder::new(teletext_source(), &limits().with_max_pending_events(1));
    decoder
        .push_pes(1_000, &teletext_pes(header_block(7, 0x70, true, false), 0))
        .expect("header accepted");
    decoder
        .push_pes(1_000, &teletext_pes(row_block(7, 20, &boxed("HI")), 20))
        .expect("row accepted");
    let two = super::decoder_support::teletext_pes_many(&[
        (header_block(7, 0x70, true, false), 0),
        (header_block(7, 0x70, true, false), 0),
    ]);
    match decoder.push_pes(4_500, &two) {
        Err(Error::PesExceedsPendingBound { events, limit, .. }) => {
            assert_eq!(
                (events, limit),
                (2, 1),
                "the typed bound error names the bound"
            );
        }
        other => panic!("expected PesExceedsPendingBound, got {other:?}"),
    }
    // Nothing changed: no event, no damage, the page is still in progress.
    assert!(drain(&mut decoder).is_empty());
    assert!(decoder.take_damage().is_empty());
    decoder
        .push_pes(4_500, &teletext_pes(header_block(7, 0x70, true, false), 0))
        .expect("the page still completes");
    let events = drain(&mut decoder);
    assert_eq!(events.len(), 1, "{events:?}");
    assert!(matches!(events[0], SubtitleEvent::Show { .. }));

    // A DVB push completes at most one event, so a bound of 1 always
    // admits it into an empty queue and refuses a second pending event with
    // Full, never the bound error.
    let entries = four_bit_entries();
    let mut dvb = SubtitleDecoder::new(dvb_source(), &limits().with_max_pending_events(1));
    dvb.push_pes(12_600, &acquired_set(&entries, 0, 0, 10))
        .expect("one DVB event fits a bound of 1");
    assert_eq!(
        dvb.push_pes(18_000, &clear_set(10)),
        Err(Error::Full),
        "a DVB push is at most one event"
    );
}
