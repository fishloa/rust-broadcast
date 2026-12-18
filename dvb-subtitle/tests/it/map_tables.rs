//! Map tables (EN 300 743 §10.4-§10.6, Tables 39-41, and Table 20's
//! `data_type` 0x20-0x22 sub-blocks) and depth reductions (§9.1-§9.3).

use broadcast_core::{Parse, Serialize};
use dvb_subtitle::{
    DataType, MapTable, MapTable2To4, MapTable2To8, MapTable4To8, ObjectDataPayload,
    ObjectDataSegment, PixelDataSubBlock, reduce_4_to_2, reduce_8_to_2, reduce_8_to_4,
};

fn bits(value: u8, width: u32) -> Vec<u8> {
    (0..width).map(|i| value >> (width - 1 - i) & 1).collect()
}

fn from_bits(bits: &[u8]) -> u8 {
    bits.iter().fold(0u8, |acc, &b| acc << 1 | b)
}

#[test]
fn default_table_rows_39() {
    let rows = [
        (0b00u8, 0b0000u8),
        (0b01, 0b0111),
        (0b10, 0b1000),
        (0b11, 0b1111),
    ];
    let table = MapTable2To4::default_table();
    for (input, output) in rows {
        assert_eq!(table.map(input), Some(output), "Table 39 row {input:02b}");
    }
    assert_eq!(table.map(0b100), None);
}

#[test]
fn default_table_rows_40() {
    let rows = [
        (0b00u8, 0b0000_0000u8),
        (0b01, 0b0111_0111),
        (0b10, 0b1000_1000),
        (0b11, 0b1111_1111),
    ];
    let table = MapTable2To8::default_table();
    for (input, output) in rows {
        assert_eq!(table.map(input), Some(output), "Table 40 row {input:02b}");
    }
}

#[test]
fn default_table_rows_41() {
    let table = MapTable4To8::default_table();
    for input in 0..16u8 {
        let expected = input << 4 | input;
        assert_eq!(table.map(input), Some(expected), "Table 41 row {input:04b}");
    }
    assert_eq!(table.map(16), None);
}

#[test]
fn reduce_4_to_2_matches_bo_equations_exhaustive() {
    for input in 0..16u8 {
        let bi = bits(input, 4);
        let bo1 = bi[0];
        let bo2 = bi[1] | bi[2] | bi[3];
        assert_eq!(
            reduce_4_to_2(input),
            from_bits(&[bo1, bo2]),
            "§9.1 input {input:04b}"
        );
    }
}

#[test]
fn reduce_8_to_2_matches_bo_equations_exhaustive() {
    for input in 0..=u8::MAX {
        let bi = bits(input, 8);
        let bo1 = bi[0];
        let bo2 = bi[1] | bi[2] | bi[3];
        assert_eq!(
            reduce_8_to_2(input),
            from_bits(&[bo1, bo2]),
            "§9.2 input {input:08b}"
        );
    }
}

#[test]
fn reduce_8_to_4_matches_bo_equations_exhaustive() {
    for input in 0..=u8::MAX {
        let bi = bits(input, 8);
        let out = [bi[0], bi[1], bi[2], bi[3]];
        assert_eq!(
            reduce_8_to_4(input),
            from_bits(&out),
            "§9.3 input {input:08b}"
        );
    }
}

#[test]
fn a_parsed_map_table_sub_block_overrides_the_default_and_round_trips() {
    let table_2_to_4 = [0x31, 0x20];
    let table_2_to_8 = [0x10, 0x20, 0x30, 0x40];
    let table_4_to_8 = [
        0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B, 0x0C, 0x0D, 0x0E, 0x0F,
        0x10,
    ];

    let mut top = vec![0x20];
    top.extend_from_slice(&table_2_to_4);
    top.extend_from_slice(&[0x21]);
    top.extend_from_slice(&table_2_to_8);
    top.extend_from_slice(&[0x22]);
    top.extend_from_slice(&table_4_to_8);
    top.extend_from_slice(&[0xF0]);

    // Build the segment the way Table 17 lays it out: header(6) + object_id(2)
    // + flags(1) + top_field_data_block_length(2) + bottom length(2) + top
    // sub-blocks + bottom sub-blocks.
    let mut body = Vec::new();
    body.extend_from_slice(&0x0001u16.to_be_bytes());
    body.push(0x00);
    body.extend_from_slice(&(top.len() as u16).to_be_bytes());
    body.extend_from_slice(&0u16.to_be_bytes());
    body.extend_from_slice(&top);
    let seg_len = (2 + 1 + 4 + top.len()) as u16;
    let mut bytes = vec![0x0F, 0x13, 0x00, 0x01];
    bytes.extend_from_slice(&seg_len.to_be_bytes());
    bytes.extend_from_slice(&body);
    let seg = ObjectDataSegment::parse(&bytes).expect("object data segment");
    let out = seg.try_to_bytes().expect("serialize");
    assert_eq!(out, bytes, "byte-exact round trip");

    let ObjectDataPayload::InterlacedPixels(interlaced) = &seg.payload else {
        panic!("expected interlaced pixels");
    };
    let blocks = &interlaced.top_sub_blocks;
    assert_eq!(blocks[0].data_type(), DataType::MapTable2To4);
    assert_eq!(blocks[1].data_type(), DataType::MapTable2To8);
    assert_eq!(blocks[2].data_type(), DataType::MapTable4To8);

    let typed: Vec<MapTable> = blocks.iter().filter_map(MapTable::from_sub_block).collect();
    assert_eq!(typed.len(), 3);

    let MapTable::TwoToFour(t) = typed[0] else {
        panic!("expected 2-to-4");
    };
    assert_ne!(t, MapTable2To4::default_table());
    assert_eq!(t.entries(), [0x3, 0x1, 0x2, 0x0]);
    assert_eq!(t.map(0), Some(3));
    assert_eq!(t.to_bytes(), table_2_to_4);
    assert_eq!(t.try_to_bytes().unwrap(), table_2_to_4);

    let MapTable::TwoToEight(t) = typed[1] else {
        panic!("expected 2-to-8");
    };
    assert_ne!(t, MapTable2To8::default_table());
    assert_eq!(t.entries(), [0x10, 0x20, 0x30, 0x40]);
    assert_eq!(t.to_bytes(), table_2_to_8);
    assert_eq!(t.try_to_bytes().unwrap(), table_2_to_8);

    let MapTable::FourToEight(t) = typed[2] else {
        panic!("expected 4-to-8");
    };
    assert_ne!(t, MapTable4To8::default_table());
    assert_eq!(t.entries()[0], 0x01);
    assert_eq!(t.entries()[15], 0x10);
    assert_eq!(t.to_bytes(), table_4_to_8);
    assert_eq!(t.try_to_bytes().unwrap(), table_4_to_8);

    // Every sub-block is also a valid PixelDataSubBlock of its type and its
    // data() is exactly the table payload.
    assert_eq!(blocks[0].data(), table_2_to_4);
    assert_eq!(blocks[1].data(), table_2_to_8);
    assert_eq!(blocks[2].data(), table_4_to_8);
    assert!(PixelDataSubBlock::new(DataType::MapTable2To4, &table_2_to_4).is_ok());
}

#[test]
fn map_table_names_and_display() {
    let table = MapTable::from(MapTable2To4::default_table());
    assert_eq!(table.name(), "2_to_4_map_table");
    assert_eq!(table.to_string(), "2_to_4_map_table");
    assert_eq!(table.data_type(), DataType::MapTable2To4);
    let table = MapTable::from(MapTable2To8::default_table());
    assert_eq!(table.to_string(), "2_to_8_map_table");
    assert_eq!(table.data_type(), DataType::MapTable2To8);
    let table = MapTable::from(MapTable4To8::default_table());
    assert_eq!(table.to_string(), "4_to_8_map_table");
    assert_eq!(table.data_type(), DataType::MapTable4To8);
}

#[test]
fn short_map_table_payloads_are_refused() {
    assert!(dvb_subtitle::parse_2_to_4(&[0x00]).is_err());
    assert!(dvb_subtitle::parse_2_to_8(&[0, 0, 0]).is_err());
    assert!(dvb_subtitle::parse_4_to_8(&[0; 15]).is_err());
}
