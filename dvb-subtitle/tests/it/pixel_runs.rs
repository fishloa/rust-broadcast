//! Pixel-data run-length decoding — ETSI EN 300 743 §7.2.5.2, Tables 22–26
//! (`private/specs-verified/dvb/dvb-subtitle/tables/en_300_743/`), plus the
//! sub-block dispatch (Tables 20/21) and the Object Data Segment payload
//! offsets (§7.2.5, Table 17).

use broadcast_core::{Parse, Serialize};
use dvb_subtitle::{
    DataType, Error, ObjectCodingMethod, ObjectDataPayload, ObjectDataSegment, PixelDataSubBlock,
    PixelDepth, PixelRun,
};

struct Bits {
    bits: Vec<u8>,
}

impl Bits {
    fn new() -> Self {
        Bits { bits: Vec::new() }
    }

    fn value(&mut self, value: u32, n: usize) -> &mut Self {
        for i in (0..n).rev() {
            self.bits.push(((value >> i) & 1) as u8);
        }
        self
    }

    fn bytes(&self) -> Vec<u8> {
        let mut out = vec![0u8; self.bits.len().div_ceil(8)];
        for (i, bit) in self.bits.iter().enumerate() {
            if *bit != 0 {
                out[i / 8] |= 0x80 >> (i % 8);
            }
        }
        out
    }
}

fn runs(data_type: DataType, data: &[u8]) -> Vec<PixelRun> {
    let block = PixelDataSubBlock::new(data_type, data).expect("valid sub-block");
    block
        .runs()
        .expect("code string sub-block")
        .take(16)
        .collect::<Vec<_>>()
}

fn run(pixel_code: u8, run_length: u32) -> PixelRun {
    PixelRun {
        pixel_code,
        run_length,
    }
}

fn segment(flags: u8, payload: &[u8]) -> Vec<u8> {
    let body_len = 3 + payload.len();
    let mut out = vec![0x0F, 0x13, 0x00, 0x01];
    out.extend_from_slice(&(body_len as u16).to_be_bytes());
    out.extend_from_slice(&[0x00, 0x0A, flags]);
    out.extend_from_slice(payload);
    out
}

fn interlaced(top: &[u8], bottom: &[u8], stuffing: &[u8]) -> Vec<u8> {
    let mut payload = Vec::new();
    payload.extend_from_slice(&(top.len() as u16).to_be_bytes());
    payload.extend_from_slice(&(bottom.len() as u16).to_be_bytes());
    payload.extend_from_slice(top);
    payload.extend_from_slice(bottom);
    payload.extend_from_slice(stuffing);
    segment(0x00, &payload)
}

#[test]
fn two_bit_pixel_codes_and_runs() {
    let mut b = Bits::new();
    b.value(3, 2) // one pixel of code 3
        .value(1, 2) // one pixel of code 1
        .value(0, 2)
        .value(1, 1)
        .value(0b101, 3)
        .value(1, 2) // run 8 of code 1
        .value(0, 2)
        .value(0, 1)
        .value(1, 1) // one pixel of code 0
        .value(0, 2)
        .value(0, 1)
        .value(0, 1)
        .value(0b01, 2) // two pixels of code 0
        .value(0, 2)
        .value(0, 1)
        .value(0, 1)
        .value(0b10, 2)
        .value(0b1001, 4)
        .value(2, 2) // run 21 of code 2
        .value(0, 2)
        .value(0, 1)
        .value(0, 1)
        .value(0b11, 2)
        .value(0b0101_1010, 8)
        .value(3, 2) // run 119 of code 3
        .value(1, 2) // one pixel of code 1
        .value(0, 2)
        .value(0, 1)
        .value(1, 1) // one pixel of code 0
        .value(0, 6); // end_of_string
    assert_eq!(
        runs(DataType::CodeString2Bit, &b.bytes()),
        vec![
            run(3, 1),
            run(1, 1),
            run(1, 8),
            run(0, 1),
            run(0, 2),
            run(2, 21),
            run(3, 119),
            run(1, 1),
            run(0, 1),
        ]
    );
}

#[test]
fn four_bit_pixel_codes_and_runs() {
    let mut b = Bits::new();
    b.value(5, 4) // one pixel of code 5
        .value(0, 4)
        .value(0, 1)
        .value(0b101, 3) // run 7 of code 0
        .value(0, 4)
        .value(1, 1)
        .value(0, 1)
        .value(0b10, 2)
        .value(0b1010, 4) // run 6 of code 10
        .value(0, 4)
        .value(1, 1)
        .value(1, 1)
        .value(0b00, 2) // one pixel of code 0
        .value(0, 4)
        .value(1, 1)
        .value(1, 1)
        .value(0b01, 2) // two pixels of code 0
        .value(0, 4)
        .value(1, 1)
        .value(1, 1)
        .value(0b10, 2)
        .value(0b0110, 4)
        .value(0b1100, 4) // run 15 of code 12
        .value(0, 4)
        .value(1, 1)
        .value(1, 1)
        .value(0b11, 2)
        .value(0b0101_1010, 8)
        .value(0b0011, 4) // run 115 of code 3
        .value(9, 4) // one pixel of code 9
        .value(0, 4)
        .value(1, 1)
        .value(1, 1)
        .value(0b01, 2) // two pixels of code 0
        .value(0, 8); // end_of_string
    assert_eq!(
        runs(DataType::CodeString4Bit, &b.bytes()),
        vec![
            run(5, 1),
            run(0, 7),
            run(10, 6),
            run(0, 1),
            run(0, 2),
            run(12, 15),
            run(3, 115),
            run(9, 1),
            run(0, 2),
        ]
    );
}

#[test]
fn eight_bit_pixel_codes_and_runs() {
    let data = [
        0x5A, // one pixel of code 0x5A
        0x00, 0x05, // run 5 of code 0
        0x00, 0x85, 0x33, // run 5 of code 0x33
        0x11, // one pixel of code 0x11
        0x00, 0x00, // end_of_string
    ];
    assert_eq!(
        runs(DataType::CodeString8Bit, &data),
        vec![run(0x5A, 1), run(0, 5), run(0x33, 5), run(0x11, 1)]
    );
    // Truncated tails stop cleanly.
    assert!(runs(DataType::CodeString8Bit, &[0x00]).is_empty());
    assert!(runs(DataType::CodeString8Bit, &[0x00, 0x80]).is_empty());
    assert!(runs(DataType::CodeString8Bit, &[]).is_empty());
}

fn assert_scanned_len(data_type: u8, code_bytes: &[u8], expected: usize) {
    let mut top = vec![data_type];
    top.extend_from_slice(code_bytes);
    // A map-table sub-block must start exactly where the code string ends.
    top.extend_from_slice(&[0x20, 0xAA, 0xBB]);
    let wire = interlaced(&top, &[], &[]);
    let seg = ObjectDataSegment::parse(&wire).unwrap();
    let ObjectDataPayload::InterlacedPixels(ip) = &seg.payload else {
        panic!("expected interlaced payload");
    };
    assert_eq!(ip.top_sub_blocks[0].data().len(), expected);
    assert_eq!(ip.top_sub_blocks[1].data_type(), DataType::MapTable2To4);
    assert_eq!(ip.top_sub_blocks[1].data(), &[0xAA, 0xBB]);
}

#[test]
fn code_string_scanners_consume_the_right_byte_count() {
    // 2-bit: six tokens of mixed lengths + end = 54 bits -> 7 bytes.
    let mut b = Bits::new();
    b.value(0b10, 2)
        .value(0, 2)
        .value(1, 1)
        .value(0b101, 3)
        .value(1, 2)
        .value(0, 2)
        .value(0, 1)
        .value(1, 1)
        .value(0, 2)
        .value(0, 1)
        .value(0, 1)
        .value(0b01, 2)
        .value(0, 2)
        .value(0, 1)
        .value(0, 1)
        .value(0b10, 2)
        .value(0b1001, 4)
        .value(2, 2)
        .value(0, 2)
        .value(0, 1)
        .value(0, 1)
        .value(0b11, 2)
        .value(0b0101_1010, 8)
        .value(3, 2)
        .value(0, 6);
    assert_scanned_len(0x10, &b.bytes(), 7);

    // 4-bit: seven tokens + end = 84 bits -> 11 bytes.
    let mut b = Bits::new();
    b.value(5, 4)
        .value(0, 4)
        .value(0, 1)
        .value(0b101, 3)
        .value(0, 4)
        .value(1, 1)
        .value(0, 1)
        .value(0b10, 2)
        .value(0b1010, 4)
        .value(0, 4)
        .value(1, 1)
        .value(1, 1)
        .value(0b00, 2)
        .value(0, 4)
        .value(1, 1)
        .value(1, 1)
        .value(0b01, 2)
        .value(0, 4)
        .value(1, 1)
        .value(1, 1)
        .value(0b10, 2)
        .value(0b0110, 4)
        .value(0b1100, 4)
        .value(0, 4)
        .value(1, 1)
        .value(1, 1)
        .value(0b11, 2)
        .value(0b0101_1010, 8)
        .value(0b0011, 4)
        .value(0, 8);
    assert_scanned_len(0x11, &b.bytes(), 11);

    // 8-bit: pixel + two run codes + end = 8 bytes.
    let data = [0x5A, 0x00, 0x05, 0x00, 0x85, 0x33, 0x00, 0x00];
    assert_scanned_len(0x12, &data, 8);
}

#[test]
fn sub_block_type_names() {
    assert_eq!(DataType::CodeString2Bit.name(), "2-bit_code_string");
    assert_eq!(DataType::CodeString4Bit.name(), "4-bit_code_string");
    assert_eq!(DataType::CodeString8Bit.name(), "8-bit_code_string");
    assert_eq!(DataType::MapTable2To4.name(), "2_to_4_map_table");
    assert_eq!(DataType::MapTable2To8.name(), "2_to_8_map_table");
    assert_eq!(DataType::MapTable4To8.name(), "4_to_8_map_table");
    assert_eq!(DataType::EndOfLine.name(), "end_of_line");
    assert_eq!(DataType::Reserved(0x30).name(), "reserved");
    assert_eq!(ObjectCodingMethod::Pixels.name(), "pixels");
    assert_eq!(ObjectCodingMethod::Characters.name(), "characters");
    assert_eq!(
        ObjectCodingMethod::ProgressivePixels.name(),
        "progressive_pixels"
    );
    assert_eq!(ObjectCodingMethod::Reserved(3).name(), "reserved");
}

#[test]
fn pixel_sub_block_dispatch_and_map_table_sizes() {
    let mut top = vec![
        0x10u8, 0x00, // 2-bit: end + stuffing
        0x11, 0x00, // 4-bit: end
        0x12, 0x00, 0x00, // 8-bit: end
        0x20, 0xAA, 0xBB, // 2-to-4 map table (2 bytes)
    ];
    top.extend_from_slice(&[0x21, 0x01, 0x02, 0x03, 0x04]); // 2-to-8 (4 bytes)
    let mut table_4to8 = vec![0x22u8];
    table_4to8.extend(0u8..16);
    top.extend_from_slice(&table_4to8);
    top.push(0xF0); // end of line

    let wire = interlaced(&top, &[], &[]);
    let seg = ObjectDataSegment::parse(&wire).unwrap();
    let ObjectDataPayload::InterlacedPixels(ip) = &seg.payload else {
        panic!("expected interlaced payload");
    };
    let blocks = &ip.top_sub_blocks;
    assert_eq!(blocks.len(), 7);
    assert_eq!(blocks[0].data_type(), DataType::CodeString2Bit);
    assert_eq!(blocks[1].data_type(), DataType::CodeString4Bit);
    assert_eq!(blocks[2].data_type(), DataType::CodeString8Bit);
    assert_eq!(blocks[3].data_type(), DataType::MapTable2To4);
    assert_eq!(blocks[3].data(), &[0xAA, 0xBB]);
    assert_eq!(blocks[4].data_type(), DataType::MapTable2To8);
    assert_eq!(blocks[4].data(), &[0x01, 0x02, 0x03, 0x04]);
    assert_eq!(blocks[5].data_type(), DataType::MapTable4To8);
    assert_eq!(blocks[5].data().len(), 16);
    assert_eq!(blocks[6].data_type(), DataType::EndOfLine);
    assert!(blocks[6].data().is_empty());

    let out = seg.try_to_bytes().unwrap();
    assert_eq!(out, interlaced(&top, &[], &[]));
}

#[test]
fn top_and_bottom_field_offsets_are_independent() {
    let and_then = |bytes: usize| {
        let mut top = vec![0xF0u8];
        for _ in 0..bytes {
            top.extend_from_slice(&[0x20, 0xAA, 0xBB]);
        }
        top
    };
    let top = and_then(299);
    let bottom = and_then(69);
    let bytes = interlaced(&top, &bottom, &[]);
    let seg = ObjectDataSegment::parse(&bytes).unwrap();
    let ObjectDataPayload::InterlacedPixels(ip) = &seg.payload else {
        panic!("expected interlaced payload");
    };
    assert_eq!(ip.top_sub_blocks.len(), 1 + 299);
    assert_eq!(ip.top_sub_blocks[0].data_type(), DataType::EndOfLine);
    assert_eq!(ip.top_sub_blocks[1].data(), &[0xAA, 0xBB]);
    assert_eq!(ip.bottom_sub_blocks.len(), 1 + 69);
    assert_eq!(ip.bottom_sub_blocks[1].data(), &[0xAA, 0xBB]);
    assert_eq!(ip.bottom_sub_blocks[69].data(), &[0xAA, 0xBB]);
    assert!(ip.stuffing.bytes().is_empty());
    assert_eq!(seg.try_to_bytes().unwrap(), bytes);
}

#[test]
fn stuffing_byte_is_modelled_and_preserved() {
    let top = [0xF0u8];
    let bytes = interlaced(&top, &top, &[0x00]);
    let seg = ObjectDataSegment::parse(&bytes).unwrap();
    let ObjectDataPayload::InterlacedPixels(ip) = &seg.payload else {
        panic!("expected interlaced payload");
    };
    assert_eq!(ip.stuffing, dvb_subtitle::Stuffing::Recommended);
    assert_eq!(seg.try_to_bytes().unwrap(), bytes);

    let bare = interlaced(&top, &top, &[]);
    let seg = ObjectDataSegment::parse(&bare).unwrap();
    let ObjectDataPayload::InterlacedPixels(ip) = &seg.payload else {
        panic!("expected interlaced payload");
    };
    assert_eq!(ip.stuffing, dvb_subtitle::Stuffing::Absent);
    assert_eq!(seg.try_to_bytes().unwrap(), bare);

    let odd = interlaced(&top, &top, &[0x55]);
    let seg = ObjectDataSegment::parse(&odd).unwrap();
    let ObjectDataPayload::InterlacedPixels(ip) = &seg.payload else {
        panic!("expected interlaced payload");
    };
    assert_eq!(ip.stuffing, dvb_subtitle::Stuffing::Other(vec![0x55]));
    assert_eq!(seg.try_to_bytes().unwrap(), odd);
}

#[test]
fn character_payload_parses_and_serializes() {
    // version 0xB, coding method 1 (characters), non-modifying colour flag.
    let flags = 0xB0 | (1 << 2) | 0x02;
    let payload = [0x02u8, 0x00, 0x41, 0x20, 0xAC];
    let bytes = segment(flags, &payload);
    let seg = ObjectDataSegment::parse(&bytes).unwrap();
    assert_eq!(seg.object_id, 10);
    assert_eq!(seg.object_version_number, 0xB);
    assert_eq!(seg.object_coding_method, ObjectCodingMethod::Characters);
    assert!(seg.non_modifying_colour_flag);
    let ObjectDataPayload::Characters {
        character_codes, ..
    } = &seg.payload
    else {
        panic!("expected characters");
    };
    assert_eq!(character_codes, &[0x0041, 0x20AC]);
    assert_eq!(seg.try_to_bytes().unwrap(), bytes);

    // One character code needs 3 payload bytes.
    let one = segment(0x04, &[0x01, 0x00, 0x42]);
    let seg = ObjectDataSegment::parse(&one).unwrap();
    let ObjectDataPayload::Characters {
        character_codes, ..
    } = &seg.payload
    else {
        panic!("expected characters");
    };
    assert_eq!(character_codes, &[0x0042]);

    // Truncated code arrays are rejected.
    assert!(ObjectDataSegment::parse(&segment(0x04, &[0x01, 0x00])).is_err());
    assert!(ObjectDataSegment::parse(&segment(0x04, &[0x03, 0, 0, 0, 0, 0])).is_err());
    // An empty payload cannot hold the count byte.
    assert!(ObjectDataSegment::parse(&segment(0x04, &[])).is_err());
}

#[test]
fn progressive_payload_parses_and_serializes() {
    let flags = 0x08; // coding method 2
    let mut payload = vec![0x12u8, 0x34, 0x05, 0x67, 0x00, 0x03];
    payload.extend_from_slice(&[0xDE, 0xAD, 0xBE]);
    let bytes = segment(flags, &payload);
    let seg = ObjectDataSegment::parse(&bytes).unwrap();
    assert_eq!(
        seg.object_coding_method,
        ObjectCodingMethod::ProgressivePixels
    );
    let ObjectDataPayload::ProgressivePixels(pp) = &seg.payload else {
        panic!("expected progressive pixels");
    };
    assert_eq!(pp.bitmap_width, 0x1234);
    assert_eq!(pp.bitmap_height, 0x0567);
    assert_eq!(pp.compressed_data, &[0xDE, 0xAD, 0xBE]);
    assert_eq!(seg.try_to_bytes().unwrap(), bytes);

    // Declared compressed length beyond the payload is rejected.
    let truncated = segment(flags, &[0x00, 0x01, 0x00, 0x01, 0x00, 0x03]);
    assert!(ObjectDataSegment::parse(&truncated).is_err());
    // Short of the 6-byte progressive header.
    assert!(ObjectDataSegment::parse(&segment(flags, &[0x00, 0x01])).is_err());
}

#[test]
fn reserved_coding_method_preserves_raw_payload() {
    let flags = 0x0C; // coding method 3 (reserved)
    let payload = [0x11u8, 0x22, 0x33];
    let bytes = segment(flags, &payload);
    let seg = ObjectDataSegment::parse(&bytes).unwrap();
    assert_eq!(seg.object_coding_method, ObjectCodingMethod::Reserved(3));
    let ObjectDataPayload::Reserved {
        coding_method,
        data,
    } = &seg.payload
    else {
        panic!("expected reserved payload");
    };
    assert_eq!(*coding_method, 3);
    assert_eq!(*data, &payload[..]);
    assert_eq!(seg.try_to_bytes().unwrap(), bytes);
}

#[test]
fn pixel_coding_method_and_object_fields() {
    let bytes = segment(0x00, &[0x00, 0x00, 0x00, 0x00]);
    let seg = ObjectDataSegment::parse(&bytes).unwrap();
    assert_eq!(seg.page_id, 1);
    assert_eq!(seg.object_id, 10);
    assert_eq!(seg.object_version_number, 0);
    assert_eq!(seg.object_coding_method, ObjectCodingMethod::Pixels);
    assert!(!seg.non_modifying_colour_flag);

    // The 3-byte fixed header is required.
    assert!(ObjectDataSegment::parse(&[0x0F, 0x13, 0x00, 0x01, 0x00, 0x02, 0x00, 0x0A]).is_err());
    // A short outer buffer must be rejected without panicking.
    assert!(ObjectDataSegment::parse(&[0x0F, 0x13, 0x00]).is_err());
    // Declared segment length beyond the buffer is rejected.
    let mut short = segment(0x00, &[0x00, 0x00, 0x00, 0x00]);
    let len = u16::from_be_bytes([short[4], short[5]]) + 1;
    short[4..6].copy_from_slice(&len.to_be_bytes());
    assert!(ObjectDataSegment::parse(&short).is_err());
}

#[test]
fn truncated_cross_byte_reads_stop_cleanly() {
    // The 8-bit run-length field starts at bit 6 and its second byte is
    // missing: the zero-padded read must not slice past the data.
    assert_eq!(
        runs(DataType::CodeString2Bit, &[0b0000_1101]),
        vec![run(0, 93)]
    );
    // 4-bit switch_3 = 10 starts at bit 6 with no second byte.
    assert_eq!(
        runs(DataType::CodeString4Bit, &[0b0000_1110]),
        vec![run(0, 9)]
    );
}

fn token_2bit(b: &mut Bits, variant: usize) {
    match variant {
        0 => {
            b.value(1, 2);
        }
        1 => {
            b.value(2, 2);
        }
        2 => {
            b.value(0, 2).value(1, 1).value(0b011, 3).value(2, 2);
        }
        3 => {
            b.value(0, 2).value(0, 1).value(1, 1);
        }
        4 => {
            b.value(0, 2).value(0, 1).value(0, 1).value(0b01, 2);
        }
        _ => {
            b.value(0, 2)
                .value(0, 1)
                .value(0, 1)
                .value(0b10, 2)
                .value(0b1001, 4)
                .value(1, 2);
        }
    }
}

fn token_4bit(b: &mut Bits, variant: usize) {
    match variant {
        0 => {
            b.value(5, 4);
        }
        1 => {
            b.value(0, 4).value(0, 1).value(0b101, 3);
        }
        2 => {
            b.value(0, 4)
                .value(1, 1)
                .value(0, 1)
                .value(0b01, 2)
                .value(0b1010, 4);
        }
        3 => {
            b.value(0, 4).value(1, 1).value(1, 1).value(0b00, 2);
        }
        4 => {
            b.value(0, 4).value(1, 1).value(1, 1).value(0b01, 2);
        }
        5 => {
            b.value(0, 4)
                .value(1, 1)
                .value(1, 1)
                .value(0b10, 2)
                .value(0b0110, 4)
                .value(0b1100, 4);
        }
        _ => {
            b.value(0, 4)
                .value(1, 1)
                .value(1, 1)
                .value(0b11, 2)
                .value(0b0101_1010, 8)
                .value(0b0011, 4);
        }
    }
}

#[test]
fn scanner_byte_length_sweep() {
    for first in 0..6 {
        for second in 0..6 {
            let mut b = Bits::new();
            token_2bit(&mut b, first);
            token_2bit(&mut b, second);
            b.value(0, 6);
            let expected = b.bits.len().div_ceil(8);
            assert_scanned_len(0x10, &b.bytes(), expected);
        }
    }
    for first in 0..7 {
        for second in 0..7 {
            let mut b = Bits::new();
            token_4bit(&mut b, first);
            token_4bit(&mut b, second);
            b.value(0, 8);
            let expected = b.bits.len().div_ceil(8);
            assert_scanned_len(0x11, &b.bytes(), expected);
        }
    }
    let cells: [&[u8]; 5] = [
        &[0x01],
        &[0x5A],
        &[0x00, 0x01],
        &[0x00, 0x83, 0x11],
        &[0x00, 0xFF, 0x5A],
    ];
    for first in cells {
        for second in cells {
            let mut data = Vec::new();
            data.extend_from_slice(first);
            data.extend_from_slice(second);
            data.extend_from_slice(&[0x00, 0x00]);
            let expected = data.len();
            assert_scanned_len(0x12, &data, expected);
        }
    }
}

fn next_rand(state: &mut u32) -> u32 {
    *state ^= *state << 13;
    *state ^= *state >> 17;
    *state ^= *state << 5;
    *state
}

#[test]
fn scanner_random_stream_sweep() {
    let mut state = 0x1234_5678u32;
    for _ in 0..2000 {
        let count = 1 + (next_rand(&mut state) as usize % 5);
        let mut b = Bits::new();
        for _ in 0..count {
            token_2bit(&mut b, next_rand(&mut state) as usize % 6);
        }
        b.value(0, 6);
        let expected = b.bits.len().div_ceil(8);
        assert_scanned_len(0x10, &b.bytes(), expected);

        let count = 1 + (next_rand(&mut state) as usize % 5);
        let mut b = Bits::new();
        for _ in 0..count {
            token_4bit(&mut b, next_rand(&mut state) as usize % 7);
        }
        b.value(0, 8);
        let expected = b.bits.len().div_ceil(8);
        assert_scanned_len(0x11, &b.bytes(), expected);

        let count = 1 + (next_rand(&mut state) as usize % 5);
        let mut data = Vec::new();
        for _ in 0..count {
            match next_rand(&mut state) % 3 {
                0 => data.push((next_rand(&mut state) as u8).max(1)),
                1 => {
                    data.push(0x00);
                    data.push((next_rand(&mut state) as u8 & 0x7F).max(1));
                }
                _ => {
                    data.push(0x00);
                    data.push(0x80 | ((next_rand(&mut state) as u8 & 0x7F).max(3)));
                    data.push(next_rand(&mut state) as u8);
                }
            }
        }
        data.extend_from_slice(&[0x00, 0x00]);
        assert_scanned_len(0x12, &data, data.len());
    }
}

#[test]
fn cross_byte_iterator_reads_pin_both_bytes() {
    // switch_3 = 11 with the 8-bit run-length field starting at bit 6: the
    // field spans two bytes, so both halves must be combined correctly.
    let mut b = Bits::new();
    b.value(0, 2)
        .value(0, 1)
        .value(0, 1)
        .value(0b11, 2)
        .value(0b1011_0100, 8)
        .value(3, 2)
        .value(2, 2) // one pixel of code 2
        .value(0, 2)
        .value(0, 1)
        .value(1, 1) // one pixel of code 0
        .value(0, 6);
    assert_eq!(
        runs(DataType::CodeString2Bit, &b.bytes()),
        vec![run(3, 209), run(2, 1), run(0, 1)]
    );
}

#[test]
fn map_table_wrong_length_is_refused() {
    for (data_type, expected) in [
        (DataType::MapTable2To4, 2usize),
        (DataType::MapTable2To8, 4),
        (DataType::MapTable4To8, 16),
    ] {
        let too_short = vec![0u8; expected - 1];
        let too_long = vec![0u8; expected + 1];
        assert!(matches!(
            PixelDataSubBlock::new(data_type, &too_short),
            Err(Error::SubBlockLength {
                data_type: dt,
                expected: e,
                actual: a,
                ..
            }) if dt == data_type && e == expected && a == expected - 1
        ));
        assert!(matches!(
            PixelDataSubBlock::new(data_type, &too_long),
            Err(Error::SubBlockLength {
                data_type: dt,
                expected: e,
                actual: a,
                ..
            }) if dt == data_type && e == expected && a == expected + 1
        ));
        let exact = vec![0u8; expected];
        assert_eq!(
            PixelDataSubBlock::new(data_type, &exact)
                .expect("exact length")
                .data_type(),
            data_type
        );
    }
}

#[test]
fn end_of_line_with_data_is_refused() {
    assert_eq!(
        PixelDataSubBlock::new(DataType::EndOfLine, &[0xAA]),
        Err(Error::sub_block_length(DataType::EndOfLine, 0, 1))
    );
    assert!(PixelDataSubBlock::new(DataType::EndOfLine, &[]).is_ok());
    assert!(matches!(
        PixelDataSubBlock::new(DataType::Reserved(0x30), &[0x01, 0x02]),
        Err(Error::SubBlockLength { .. })
    ));
}

#[test]
fn code_string_must_end_at_its_end_signal() {
    assert_eq!(
        PixelDataSubBlock::new(DataType::CodeString8Bit, &[0x05, 0x00, 0x00, 0xAA]),
        Err(Error::sub_block_length(DataType::CodeString8Bit, 3, 4))
    );
    assert!(PixelDataSubBlock::new(DataType::CodeString8Bit, &[0x05, 0x00, 0x00]).is_ok());
}

#[test]
fn eight_bit_short_coloured_run_is_painted_and_counted() {
    let data = [0x00, 0x82, 0x07, 0x00, 0x00];
    let block = PixelDataSubBlock::new(DataType::CodeString8Bit, &data).expect("valid sub-block");
    let mut it = block.runs().expect("code string");
    assert_eq!(it.next(), Some(run(7, 2)));
    assert_eq!(it.next(), None);
    assert_eq!(it.reserved_runs(), 1);
}

#[test]
fn eight_bit_zero_coloured_run_paints_nothing() {
    let data = [0x00, 0x80, 0x07, 0x00, 0x00];
    let block = PixelDataSubBlock::new(DataType::CodeString8Bit, &data).expect("valid sub-block");
    let mut it = block.runs().expect("code string");
    assert_eq!(it.next(), None);
    assert_eq!(it.reserved_runs(), 1);
}

#[test]
fn eight_bit_valid_coloured_run_is_not_counted() {
    let data = [0x00, 0x83, 0x07, 0x00, 0x00];
    let block = PixelDataSubBlock::new(DataType::CodeString8Bit, &data).expect("valid sub-block");
    let runs: Vec<_> = block.runs().expect("code string").collect();
    assert_eq!(runs, vec![run(7, 3)]);
    assert_eq!(block.runs().expect("code string").reserved_runs(), 0);
}

#[test]
fn data_field_and_accessors() {
    let data = [0x05, 0x00, 0x00];
    let block = PixelDataSubBlock::new(DataType::CodeString8Bit, &data).expect("valid sub-block");
    assert_eq!(block.data_type(), DataType::CodeString8Bit);
    assert_eq!(block.data(), &data);
}

/// Decode one interlaced field's sub-blocks into per-line run lists and
/// count the lines. Non-code-string sub-blocks (map tables) are returned
/// separately so the rebuild can put them back first.
type FieldLines = (Vec<Vec<PixelRun>>, Vec<(DataType, Vec<u8>)>);

fn field_lines(blocks: &[PixelDataSubBlock<'_>]) -> FieldLines {
    let mut lines = Vec::new();
    let mut tables = Vec::new();
    let mut current: Option<Vec<PixelRun>> = None;
    for block in blocks {
        match block.data_type() {
            DataType::EndOfLine => {
                if let Some(line) = current.take() {
                    lines.push(line);
                }
            }
            DataType::CodeString2Bit | DataType::CodeString4Bit | DataType::CodeString8Bit => {
                let mut runs = current.take().unwrap_or_default();
                runs.extend(block.runs().expect("code string"));
                current = Some(runs);
            }
            other => tables.push((other, block.data().to_vec())),
        }
    }
    if let Some(line) = current {
        lines.push(line);
    }
    (lines, tables)
}

/// Every coding-method-0 object in the committed subtitle fixtures: decode
/// each field's lines to pixel runs, rebuild the field with the encoder, parse
/// the rebuilt segment back, and assert the per-line pixels are identical.
#[test]
fn fixture_objects_rebuild_through_the_encoder_with_identical_pixels() {
    use dvb_subtitle::PixelRun as Run;
    use dvb_subtitle::{
        PixelDepth, code_string_data_type, encode_code_string, encode_field, interlaced_payload,
        recommended_stuffing_len,
    };

    let mut objects = 0usize;
    let mut lines_total = 0usize;
    let mut segments = Vec::new();
    for &(path, pids) in super::fixture_subtitle::CAPTURES {
        if super::fixture_subtitle::capture_bytes(path).is_none() {
            continue;
        }
        for &pid in pids {
            for (_, payload) in super::fixture_subtitle::subtitle_pes_of(path, pid) {
                let Ok(field) = dvb_subtitle::PesDataField::parse(&payload) else {
                    continue;
                };
                for seg in field.segments {
                    let dvb_subtitle::AnySegment::ObjectData(ods) = seg else {
                        continue;
                    };
                    let ObjectDataPayload::InterlacedPixels(ip) = &ods.payload else {
                        continue;
                    };
                    let mut rebuilt_top = Vec::new();
                    let mut rebuilt_bottom = Vec::new();
                    for (blocks, out) in [
                        (&ip.top_sub_blocks, &mut rebuilt_top),
                        (&ip.bottom_sub_blocks, &mut rebuilt_bottom),
                    ] {
                        let (lines, tables) = field_lines(blocks);
                        // Map tables in this fixture set: none; a rebuild with
                        // the default tables would drop custom ones, so keep
                        // the parsed bytes as typed sub-block bytes.
                        for (dt, data) in &tables {
                            out.push(dt.to_u8());
                            out.extend_from_slice(data);
                        }
                        let depth = blocks
                            .iter()
                            .find_map(PixelDataSubBlock::depth)
                            .unwrap_or(PixelDepth::Four);
                        for line in &lines {
                            out.push(code_string_data_type(depth).to_u8());
                            out.extend_from_slice(&encode_code_string(depth, line).unwrap());
                            out.push(0xF0);
                            lines_total += 1;
                        }
                    }
                    if rebuilt_top.is_empty() && rebuilt_bottom.is_empty() {
                        continue;
                    }
                    let payload_bytes = interlaced_payload(&rebuilt_top, &rebuilt_bottom).unwrap();
                    let seg_len = (3 + payload_bytes.len()) as u16;
                    let mut raw = vec![0x0F, 0x13, 0x00, 0x01];
                    raw.extend_from_slice(&seg_len.to_be_bytes());
                    raw.extend_from_slice(&[
                        ods.object_id.to_be_bytes()[0],
                        ods.object_id.to_be_bytes()[1],
                        0x00,
                    ]);
                    raw.extend_from_slice(&payload_bytes);
                    let raw: &'static [u8] = Box::leak(raw.into_boxed_slice());
                    let rebuilt = ObjectDataSegment::parse(raw).expect("rebuilt segment parses");
                    let ObjectDataPayload::InterlacedPixels(new_ip) = &rebuilt.payload else {
                        panic!("rebuilt object is interlaced pixels");
                    };
                    assert_eq!(
                        new_ip.stuffing.bytes().len(),
                        recommended_stuffing_len(rebuilt_top.len() + rebuilt_bottom.len())
                    );
                    for (before, after) in [
                        (&ip.top_sub_blocks, &new_ip.top_sub_blocks),
                        (&ip.bottom_sub_blocks, &new_ip.bottom_sub_blocks),
                    ] {
                        let (a_lines, _) = field_lines(before);
                        let (b_lines, _) = field_lines(after);
                        assert_eq!(a_lines.len(), b_lines.len(), "line count");
                        for (a, b) in a_lines.iter().zip(&b_lines) {
                            let mut merged_a: Vec<Run> = Vec::new();
                            for r in a {
                                if let Some(last) = merged_a.last_mut()
                                    && last.pixel_code == r.pixel_code
                                {
                                    last.run_length += r.run_length;
                                    continue;
                                }
                                merged_a.push(*r);
                            }
                            let mut merged_b: Vec<Run> = Vec::new();
                            for r in b {
                                if let Some(last) = merged_b.last_mut()
                                    && last.pixel_code == r.pixel_code
                                {
                                    last.run_length += r.run_length;
                                    continue;
                                }
                                merged_b.push(*r);
                            }
                            assert_eq!(merged_a, merged_b, "per-line pixels");
                        }
                    }
                    assert!(rebuilt.try_to_bytes().is_ok());
                    segments.push(rebuilt);
                    objects += 1;
                }
            }
        }
    }
    eprintln!("encoder fixture run: {objects} objects, {lines_total} lines");
    if objects == 0 {
        eprintln!(
            "no interlaced-pixels object in the loaded fixtures (private checkout absent); skipped"
        );
    }
    let _ = encode_field;
}

#[test]
fn built_payload_stuffing_follows_table_19_parity() {
    use dvb_subtitle::{Stuffing, interlaced_payload, recommended_stuffing_len};
    // Top and bottom lengths both 1 byte (sum 2, even): one 0x00 stuffing byte.
    let even = interlaced_payload(&[0xF0], &[0xF0]).unwrap();
    assert_eq!(recommended_stuffing_len(2), 1);
    assert_eq!(even, vec![0x00, 0x01, 0x00, 0x01, 0xF0, 0xF0, 0x00]);
    // segment_length = 7 + 1 + 1 + 1 = 10 (even).
    let seg_even = interlaced(&[0xF0], &[0xF0], &[0x00]);
    assert_eq!(u16::from_be_bytes([seg_even[4], seg_even[5]]), 10);
    let parsed = ObjectDataSegment::parse(&seg_even).unwrap();
    let ObjectDataPayload::InterlacedPixels(ip) = &parsed.payload else {
        panic!("expected interlaced payload");
    };
    assert_eq!(ip.stuffing, Stuffing::Recommended);
    assert!(seg_even.len().is_multiple_of(2));

    // Top 1 byte, bottom none (sum 1, odd): no stuffing byte.
    let odd = interlaced_payload(&[0xF0], &[]).unwrap();
    assert_eq!(recommended_stuffing_len(1), 0);
    assert_eq!(odd, vec![0x00, 0x01, 0x00, 0x00, 0xF0]);
    // segment_length = 7 + 1 = 8 (even).
    let seg_odd = interlaced(&[0xF0], &[], &[]);
    assert_eq!(u16::from_be_bytes([seg_odd[4], seg_odd[5]]), 8);
    let parsed = ObjectDataSegment::parse(&seg_odd).unwrap();
    let ObjectDataPayload::InterlacedPixels(ip) = &parsed.payload else {
        panic!("expected interlaced payload");
    };
    assert_eq!(ip.stuffing, Stuffing::Absent);
    assert!(seg_odd.len().is_multiple_of(2));

    // A built payload with a sub-block (encode_field output) computes the
    // stuffing from its length: three bytes is odd -> no stuffing.
    let line = [PixelRun {
        pixel_code: 1,
        run_length: 1,
    }];
    let field = dvb_subtitle::encode_field(PixelDepth::Four, &[&line], &[]).unwrap();
    let payload = interlaced_payload(&field, &[]).unwrap();
    assert_eq!(
        payload.len() % 2,
        usize::from(field.len().is_multiple_of(2))
    );
}

#[test]
fn bottom_field_accessors_handle_zero_and_nonzero_bottom_length() {
    let top = [0xF0u8];
    let bottom_blocks = [PixelDataSubBlock::new(DataType::EndOfLine, &[]).unwrap()];
    let top_blocks = [PixelDataSubBlock::new(DataType::EndOfLine, &[]).unwrap()];
    let repeated = dvb_subtitle::InterlacedPixelsData::new(top_blocks.to_vec(), Vec::new());
    assert!(repeated.bottom_repeats_top());
    assert_eq!(repeated.bottom_field_sub_blocks().len(), 1);
    assert_eq!(
        repeated.bottom_field_sub_blocks()[0].data_type(),
        DataType::EndOfLine
    );
    assert!(repeated.bottom_field_sub_blocks().as_ptr() == repeated.top_sub_blocks.as_ptr());

    let own = dvb_subtitle::InterlacedPixelsData::new(top_blocks.to_vec(), bottom_blocks.to_vec());
    assert!(!own.bottom_repeats_top());
    assert_eq!(own.bottom_field_sub_blocks().len(), 1);
    assert!(own.bottom_field_sub_blocks().as_ptr() == own.bottom_sub_blocks.as_ptr());

    // Wire: bottom length 0 parses to the repeated form; non-zero to its own.
    let seg_zero = interlaced(&top, &[], &[]);
    let parsed = ObjectDataSegment::parse(&seg_zero).unwrap();
    let ObjectDataPayload::InterlacedPixels(ip) = &parsed.payload else {
        panic!("expected interlaced payload");
    };
    assert!(ip.bottom_repeats_top());
    assert_eq!(ip.bottom_field_sub_blocks().len(), ip.top_sub_blocks.len());

    let seg_own = interlaced(&top, &[0xF0], &[0x00]);
    let parsed = ObjectDataSegment::parse(&seg_own).unwrap();
    let ObjectDataPayload::InterlacedPixels(ip) = &parsed.payload else {
        panic!("expected interlaced payload");
    };
    assert!(!ip.bottom_repeats_top());
    assert_eq!(ip.bottom_field_sub_blocks().len(), 1);
}

#[test]
fn progressive_block_validates_length_and_trailing_bytes() {
    let flags = 0x08; // coding method 2
    let data = [0xDEu8, 0xAD, 0xBE];
    let mut payload = vec![0x12u8, 0x34, 0x05, 0x67, 0x00, 0x03];
    payload.extend_from_slice(&data);
    let exact = segment(flags, &payload);
    let seg = ObjectDataSegment::parse(&exact).unwrap();
    let ObjectDataPayload::ProgressivePixels(pp) = &seg.payload else {
        panic!("expected progressive pixels");
    };
    assert_eq!(pp.compressed_data.len(), 3);
    assert!(pp.trailing.is_empty());
    assert_eq!(seg.try_to_bytes().unwrap(), exact);
    let mut out = Vec::new();
    dvb_subtitle::AnySegment::ObjectData(seg.clone()).conformance(&mut out);
    assert!(out.iter().all(|d| d.what() != "object_data: trailing bytes after the progressive pixel block, kept verbatim (Table 27)"));

    // Length too long: declared 4 with 3 bytes present -> error.
    let too_long = segment(
        flags,
        &[0x00, 0x01, 0x00, 0x01, 0x00, 0x04, 0xDE, 0xAD, 0xBE],
    );
    assert!(ObjectDataSegment::parse(&too_long).is_err());

    // Extra trailing bytes: parses, round-trips byte-identically, reports.
    let mut extra_payload = payload.clone();
    extra_payload.extend_from_slice(&[0x11, 0x22]);
    let extra = segment(flags, &extra_payload);
    let seg = ObjectDataSegment::parse(&extra).unwrap();
    let ObjectDataPayload::ProgressivePixels(pp) = &seg.payload else {
        panic!("expected progressive pixels");
    };
    assert_eq!(pp.trailing, &[0x11, 0x22]);
    assert_eq!(seg.try_to_bytes().unwrap(), extra);
    let mut out = Vec::new();
    dvb_subtitle::AnySegment::ObjectData(seg).conformance(&mut out);
    assert!(out.iter().any(|d| d.what() == "object_data: trailing bytes after the progressive pixel block, kept verbatim (Table 27)"));

    // Serializer: an over-u16 compressed slice is a length error.
    let big = vec![0u8; usize::from(u16::MAX) + 1];
    let overflow = dvb_subtitle::ProgressivePixelBlock {
        bitmap_width: 1,
        bitmap_height: 1,
        compressed_data: &big,
        trailing: &[],
    };
    let seg = ObjectDataSegment {
        page_id: 1,
        object_id: 1,
        object_version_number: 0,
        object_coding_method: ObjectCodingMethod::ProgressivePixels,
        non_modifying_colour_flag: false,
        reserved: 0,
        payload: ObjectDataPayload::ProgressivePixels(overflow),
    };
    assert!(seg.try_to_bytes().is_err());
}
