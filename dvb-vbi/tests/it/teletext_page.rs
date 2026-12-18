//! The EN 300 706 page decode through its public API, driven by the
//! committed Teletext subtitle page fixtures.
//!
//! `teletext-subtitle-synthetic.txt` is a page 888 subtitle field list
//! (issue #666); `teletext-subtitle-boxed.ts` is the same page carried in a
//! real MPEG-2 TS whose text TSDuck's independent demux agrees on (issue
//! #1041).
use dvb_vbi::teletext::{NationalOption, PageAssembler, PageHeader, decode_hamming_8_4};
use dvb_vbi::{TELETEXT_FIELD_LEN, TXT_DATA_BLOCK_LEN, TeletextDataField};

/// Marks the `data_identifier` of a DVB VBI `data_field` (ETSI EN 301 775
/// §4.4.1).
const VBI_DATA_IDENTIFIER: u8 = 0x10;

/// EBU teletext units a subtitle page arrives in (ETSI EN 301 775 §4.5).
const TELETEXT_DATA_UNIT_IDS: [u8; 2] = [
    dvb_vbi::ID_EBU_TELETEXT_NON_SUBTITLE,
    dvb_vbi::ID_EBU_TELETEXT_SUBTITLE,
];

const TS_PACKET_LEN: usize = 188;
const SYNC_BYTE: u8 = 0x47;
const PID_FIELD_LO_MASK: u8 = 0x1F;
const TELETEXT_PID: [u8; 2] = [0x01, 0x01];
const ADAPTATION_FIELD_CONTROL_SHIFT: u32 = 4;
const ADAPTATION_AND_PAYLOAD: u8 = 0b11;
const ADAPTATION_HEADER_LEN: usize = 1;
const TS_HEADER_LEN: usize = 4;
const UNIT_HEADER_LEN: usize = 2;

/// The fixture's own layout: one frame per non-comment line, a 90 kHz PTS
/// then the 44-byte field wire.
fn synthetic_fields() -> Vec<(u64, TeletextDataField)> {
    test_fixtures::read_to_string("subtitles/teletext-subtitle-synthetic.txt")
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| {
            let mut parts = l.split_whitespace();
            let pts = parts
                .next()
                .and_then(|p| p.parse().ok())
                .unwrap_or_else(|| panic!("fixture line has a pts field: {l:?}"));
            let hex = parts
                .next()
                .unwrap_or_else(|| panic!("fixture line has hex: {l:?}"));
            let field = TeletextDataField::parse(&test_fixtures::hex_bytes(hex))
                .unwrap_or_else(|e| panic!("fixture field parses: {e}"));
            (pts, field)
        })
        .collect()
}

/// Every EBU teletext data unit the committed TS carries, in transport
/// order. The TS is walked straight off the stream: each Teletext PID packet
/// carrying an adaptation field contributes its payload (H.222.0 §2.4.3.4),
/// the data field is found by the `data_identifier` that follows the PES
/// header (ETSI EN 301 775 §4.4.1), and its units are listed from there.
fn ts_fields() -> Vec<TeletextDataField> {
    let bytes = test_fixtures::read("subtitles/teletext-subtitle-boxed.ts");
    let mut fields = Vec::new();
    for packet in bytes.chunks_exact(TS_PACKET_LEN) {
        let pid_matches =
            packet[1] & PID_FIELD_LO_MASK == TELETEXT_PID[0] && packet[2] == TELETEXT_PID[1];
        let adaptation = (packet[3] >> ADAPTATION_FIELD_CONTROL_SHIFT) & 0b11;
        if packet[0] != SYNC_BYTE || !pid_matches || adaptation != ADAPTATION_AND_PAYLOAD {
            continue;
        }
        let payload_start =
            TS_HEADER_LEN + ADAPTATION_HEADER_LEN + usize::from(packet[TS_HEADER_LEN]);
        let mut rest = &packet[payload_start..];
        while rest.first().is_some_and(|b| *b != VBI_DATA_IDENTIFIER) {
            rest = &rest[1..];
        }
        let Some((_, listed)) = rest.split_first() else {
            continue;
        };
        let mut listed = listed;
        while let Some((&id, tail)) = listed.split_first() {
            let Some((&length, body)) = tail.split_first() else {
                break;
            };
            let body_len = usize::from(length);
            let Some(body) = body.get(..body_len) else {
                break;
            };
            if TELETEXT_DATA_UNIT_IDS.contains(&id)
                && body_len >= TELETEXT_FIELD_LEN
                && let Ok(field) = TeletextDataField::parse(body)
            {
                fields.push(field);
            }
            listed = &listed[UNIT_HEADER_LEN + body_len..];
        }
    }
    fields
}

#[test]
fn synthetic_page_text_is_composed_row_by_row_and_cleared_by_erase() {
    let mut asm = PageAssembler::new(8, 0x88);
    let mut seen: Vec<String> = Vec::new();
    for (_, field) in &synthetic_fields() {
        asm.push(field);
        seen.push(asm.display_text());
    }
    assert_eq!(
        seen,
        [
            String::new(),
            String::from("HELLO WORLD"),
            String::from("HELLO WORLD\nTHIS IS A TEST"),
            String::new(),
        ],
        "the page plan documented in the fixture: erase, row 20, row 22, erase"
    );
}

#[test]
fn header_fields_are_readable_from_a_parsed_block() {
    let (_, first) = synthetic_fields()
        .into_iter()
        .next()
        .expect("fixture has a first field");
    let block: [u8; TXT_DATA_BLOCK_LEN] = first.txt_data_block_logical();
    let header = PageHeader::parse(&block).expect("first fixture field is a page header");
    assert_eq!(header.page, 0x88);
    assert!(header.subtitle);
    assert!(header.erase_page);
    assert_eq!(header.national_option, NationalOption::English);
    assert_eq!(
        decode_hamming_8_4(block[0]).map(|v| v & 0x7),
        Some(0),
        "magazine field 0 is magazine 8"
    );
}

#[test]
fn ts_carried_page_matches_the_tsduck_oracle_text() {
    let fields = ts_fields();
    assert!(fields.len() > 1, "the committed TS carries a whole page");
    let oracle =
        test_fixtures::read_to_string("subtitles/teletext-subtitle-boxed.tsduck-oracle.srt");
    let want: Vec<&str> = oracle
        .lines()
        .skip(2)
        .take_while(|l| !l.trim().is_empty())
        .collect();

    let mut asm = PageAssembler::new(8, 0x88);
    let mut last = String::new();
    for field in &fields {
        asm.push(field);
        let text = asm.display_text();
        if !text.is_empty() {
            last = text;
        }
    }
    let got: Vec<&str> = last.lines().collect();
    assert_eq!(got, want, "assembler text must agree with TSDuck's demux");
}

#[test]
fn boxed_fixture_styled_rows_text_matches_display_text() {
    let fields = ts_fields();
    let mut asm = PageAssembler::new(8, 0x88);
    let mut checked = false;
    for field in &fields {
        asm.push(field);
        let want = asm.display_text();
        if want.is_empty() {
            continue;
        }
        let rows = asm.styled_rows();
        assert!(!rows.is_empty(), "displayed text implies displayed rows");
        let got: Vec<String> = rows
            .iter()
            .map(|r| String::from(r.text().trim()))
            .filter(|t| !t.is_empty())
            .collect();
        assert_eq!(got, want.lines().collect::<Vec<_>>());
        checked = true;
    }
    assert!(checked, "the fixture displays a page at some point");
}
