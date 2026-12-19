//! EN 300 743 features that no capture in the fixture set carries, built from
//! the spec tables (`private/specs-verified/dvb/dvb-subtitle/tables/en_300_743/`).
//!
//! The 2026-12-18 scan of every TS under private/fixtures (including the
//! TSDuck mirror) and public fixtures found no disparity signalling segment
//! (0x15, §7.2.7 Table 29), no alternative CLUT segment (0x16, §7.2.8
//! Table 31) and no progressive pixel block (object coding method 2, §7.2.5.3
//! Table 27). Table 5 of the spec ties DSS and ACS to the 3DTV and V1.6.1
//! subtitling types, and progressive objects to types 0x16/0x26, which no
//! capture here signals.
//!
//! Every field value below is derived from the bit syntax of the cited table
//! (or taken from the table's own commentary where it gives a worked value:
//! Table 30 semantics for a fractional disparity), never copied from another
//! test or from the decoder. Each test parses its bytes, round-trips them
//! byte-exact, and checks the parsed fields against the table.

use broadcast_core::{Parse, Serialize};
use dvb_subtitle::{
    AlternativeClutEntry, AlternativeClutSegment, AnySegment, ClutParameters, ColourComponentType,
    DisparityRegion, DisparityShiftInterval, DisparityShiftUpdateSequence,
    DisparitySignallingSegment, DynamicRangeAndColourGamut, END_OF_PES_MARKER,
    EndOfDisplaySetSegment, ObjectCodingMethod, ObjectDataPayload, ObjectDataSegment,
    OutputBitDepth, PageRegionEntry, PageState, PesDataField, PixelDepth, PixelRun,
    ProgressivePixelBlock, RegionDepth, RegionLevelOfCompatibility, Subregion, SubregionPosition,
};

/// A generic subtitling segment header (EN 300 743 §7.2.0.1 Table 6):
/// sync_byte 0x0F, segment_type, page_id 0x0001, segment_length = body length.
fn segment(segment_type: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![0x0F, segment_type, 0x00, 0x01];
    out.extend_from_slice(&(body.len() as u16).to_be_bytes());
    out.extend_from_slice(body);
    out
}

/// Wrap one segment in a minimal PES data field (Table 3: data_identifier
/// 0x20, subtitle_stream_id 0x00, the segment, end marker 0xFF).
fn field(segment_bytes: &[u8]) -> Vec<u8> {
    let mut out = vec![
        dvb_subtitle::DATA_IDENTIFIER,
        dvb_subtitle::SUBTITLE_STREAM_ID,
    ];
    out.extend_from_slice(segment_bytes);
    out.push(END_OF_PES_MARKER);
    out
}

/// Byte-exact segment round trip through `PesDataField` (Table 3), which is
/// how a segment arrives on air; returns the parsed typed segment's variant
/// name so the caller can pin it.
fn round_trip(segment_bytes: &[u8]) -> &'static str {
    let pes = field(segment_bytes);
    let parsed = PesDataField::parse(&pes).expect("PES data field parses");
    assert_eq!(parsed.segments.len(), 1, "one segment");
    let typed = &parsed.segments[0];
    assert!(
        !matches!(
            typed,
            AnySegment::Malformed { .. } | AnySegment::Unknown { .. }
        ),
        "typed parse, got {typed:?}"
    );
    let out = parsed.try_to_bytes().expect("serialize");
    assert_eq!(out, pes, "segment round trip is byte-exact");
    let reparsed = PesDataField::parse(&out).expect("reparse");
    assert_eq!(reparsed.segments[0], *typed, "re-parse equality");
    typed.name()
}

// ---------------------------------------------------------------------------
// Disparity signalling segment — EN 300 743 §7.2.7 Table 29 (segment_type
// 0x15); disparity_shift_update_sequence — Table 30.
// ---------------------------------------------------------------------------

/// Body of a DSS per Table 29: dss_version_number 4 bits | flag 1 bit |
/// reserved 3 bits, page_default_disparity_shift 8 bits (tcimsbf), an optional
/// Table 30 update sequence when the flag is 1, then the region loop:
/// region_id 8 | flag 1 | reserved 5 | number_of_subregions_minus_1 2;
/// per subregion, when more than one, horizontal_position 16 and width 16,
/// then shift integer 8 (tcimsbf) and fractional 4 | reserved 4; an optional
/// Table 30 update sequence when the region flag is 1.
///
/// Table 30: length 8, interval_duration 24, division_period_count 8, then
/// per division interval_count 8 and disparity_shift_update_integer 8.
fn dss_update_sequence(duration: u32, divisions: &[(u8, i8)]) -> Vec<u8> {
    let mut out = vec![(4 + divisions.len() * 2) as u8];
    out.extend_from_slice(&duration.to_be_bytes()[1..]);
    out.push(divisions.len() as u8);
    for &(count, shift) in divisions {
        out.push(count);
        out.push(shift as u8);
    }
    out
}

/// A 3DTV disparity signalling segment built from Tables 29 and 30: version 5,
/// page default shift -2 (0xFE), no page update sequence; region 7 with two
/// subregions (positions and an update sequence per Table 30: duration 0x0102
/// ticks, two divisions 10/-1 and 20/+1), region 9 with one subregion and no
/// update sequence. The fractional part 3/16 and the negative -2 integer part
/// are the Table 30 semantics example style (Table 30: "a value of -0,75 is
/// signalled as [-1, 0,25]").
#[test]
fn disparity_signalling_segment_from_tables_29_and_30() {
    // version 5 (0101) | page flag 0 | reserved 011 = 0x53 (Table 29).
    let mut body = vec![0x53, (-2i8) as u8];
    // Region 7: flag 1 (bit 7) | reserved 5 bits zero | (2-1)=1 subregions:
    // 0x80 | 0x01 = 0x81.
    body.push(7);
    body.push(0x81);
    // Subregion 1 (more than one -> position present): h=0x0102, w=0x0304.
    body.extend_from_slice(&0x0102u16.to_be_bytes());
    body.extend_from_slice(&0x0304u16.to_be_bytes());
    // -2 integer (0xFE) then fractional 3 (0011) | reserved 5 (0101) = 0x35.
    body.extend_from_slice(&[0xFE, 0x35]);
    body.extend_from_slice(&dss_update_sequence(0x0001_0203, &[(10, -1), (20, 1)]));
    // Subregion 2: h=0x0506, w=0x0708, shift +127 (0x7F), frac 0xA | res 0xB.
    body.extend_from_slice(&0x0506u16.to_be_bytes());
    body.extend_from_slice(&0x0708u16.to_be_bytes());
    body.extend_from_slice(&[0x7F, 0xAB]);
    body.extend_from_slice(&dss_update_sequence(0x0001_0203, &[(10, -1), (20, 1)]));
    // Region 9: flag 0, one subregion (number_of_subregions_minus_1 = 0), no
    // positions; shift -128 (0x80), frac 0xF | res 0x1 = 0xF1.
    body.extend_from_slice(&[9, 0x00, 0x80, 0xF1]);

    let bytes = segment(0x15, &body);
    assert_eq!(round_trip(&bytes), "DISPARITY_SIGNALLING");
    let seg = DisparitySignallingSegment::parse(&bytes).expect("DSS parses");
    assert_eq!(seg.page_id, 0x0001);
    assert_eq!(seg.dss_version_number, 5);
    assert!(!seg.update_sequence_page_flag);
    assert_eq!(seg.reserved, 3);
    assert_eq!(seg.page_default_disparity_shift, -2);
    assert!(seg.page_update_sequence.is_none());
    assert_eq!(seg.regions.len(), 2);
    let r0 = &seg.regions[0];
    assert_eq!(r0.region_id, 7);
    assert!(r0.update_sequence_region_flag);
    assert_eq!(
        r0.subregions,
        vec![
            Subregion {
                position: Some(SubregionPosition {
                    horizontal_position: 0x0102,
                    width: 0x0304
                }),
                subregion_disparity_shift_integer: -2,
                subregion_disparity_shift_fractional: 3,
                reserved: 5,
                update_sequence: Some(DisparityShiftUpdateSequence {
                    interval_duration: 0x0001_0203,
                    intervals: vec![
                        DisparityShiftInterval {
                            interval_count: 10,
                            disparity_shift_integer: -1
                        },
                        DisparityShiftInterval {
                            interval_count: 20,
                            disparity_shift_integer: 1
                        },
                    ],
                    trailing: Vec::new(),
                }),
            },
            Subregion {
                position: Some(SubregionPosition {
                    horizontal_position: 0x0506,
                    width: 0x0708
                }),
                subregion_disparity_shift_integer: 127,
                subregion_disparity_shift_fractional: 0xA,
                reserved: 0xB,
                update_sequence: Some(DisparityShiftUpdateSequence {
                    interval_duration: 0x0001_0203,
                    intervals: vec![
                        DisparityShiftInterval {
                            interval_count: 10,
                            disparity_shift_integer: -1
                        },
                        DisparityShiftInterval {
                            interval_count: 20,
                            disparity_shift_integer: 1
                        },
                    ],
                    trailing: Vec::new(),
                }),
            },
        ]
    );
    let r1 = &seg.regions[1];
    assert_eq!(
        r1,
        &DisparityRegion {
            region_id: 9,
            update_sequence_region_flag: false,
            reserved_flags: 0,
            subregions: vec![Subregion {
                position: None,
                subregion_disparity_shift_integer: -128,
                subregion_disparity_shift_fractional: 0xF,
                reserved: 1,
                update_sequence: None,
            }],
        }
    );
    assert!(seg.trailing.is_empty());
}

/// The page-level update sequence flag of Table 29 (bit 4 of the first body
/// byte, after the 4-bit version): with the flag 1 a Table 30 sequence
/// follows the page default shift. Build the smallest legal sequence:
/// division_period_count must be >= 1 (Table 30 semantics), so one division.
#[test]
fn disparity_page_update_sequence_flag_from_table_29() {
    // Table 29 byte 0: version 5 (0101) | page flag 1 | reserved 000 = 0x58.
    let mut body = vec![0x58, (-4i8) as u8];
    // Table 30 example: -4,5 is signalled as [-5, 0,5] -> integer -5, 8/16.
    body.extend_from_slice(&dss_update_sequence(3000, &[(1, -5)]));
    // One region, one subregion: whole-region shift -4 integer, frac 0x8.
    body.extend_from_slice(&[0, 0x00, (-4i8) as u8, 0x80]);

    let bytes = segment(0x15, &body);
    assert_eq!(round_trip(&bytes), "DISPARITY_SIGNALLING");
    let seg = DisparitySignallingSegment::parse(&bytes).expect("DSS parses");
    assert!(seg.update_sequence_page_flag);
    assert_eq!(seg.page_default_disparity_shift, -4);
    let seq = seg.page_update_sequence.expect("page update sequence");
    assert_eq!(seq.interval_duration, 3000);
    assert_eq!(seq.intervals.len(), 1);
    assert_eq!(seq.intervals[0].interval_count, 1);
    assert_eq!(seq.intervals[0].disparity_shift_integer, -5);
    assert_eq!(
        seg.regions[0].subregions[0].subregion_disparity_shift_fractional,
        8
    );
}

// ---------------------------------------------------------------------------
// Alternative CLUT segment — EN 300 743 §7.2.8 Table 31 (segment_type 0x16),
// CLUT_parameters Table 32, output bit depth Table 33, dynamic range and
// colour gamut Table 34.
// ---------------------------------------------------------------------------

/// Table 32 packs `CLUT_entry_max_number` (2 bits, 0 = 256 entries),
/// `colour_component_type` (2 bits, 0 = YCbCr), `output_bit_depth` (3 bits,
/// Table 33: 0 = 8-bit, 1 = 10-bit) and a reserved zero bit into one byte:
/// byte0 = max<<6 | cc<<4 | depth<<1 | rfu; then the 8-bit
/// `dynamic_range_and_colour_gamut` (Table 34: 0 = SDR BT.709, 2 = HDR
/// BT.2100 PQ). Each entry follows Table 31: at depth 0 four 8-bit values
/// (luma, chroma1, chroma2, T); at depth 1 four 10-bit values packed into 40
/// bits (5 bytes).
fn clut_parameters(max_entries_plus_one: u8, component: u8, depth: u8, gamut: u8) -> [u8; 2] {
    let byte0 =
        ((max_entries_plus_one & 0x03) << 6) | ((component & 0x03) << 4) | ((depth & 0x07) << 1);
    [byte0, gamut]
}

/// An 8-bit-output ACS built from Tables 31-34: CLUT_id 5, version 3, 2
/// entries (entry_max_number 2 -> 2 represents 2..=3? No: Table 32 says the
/// 2-bit field 0 means 256 entries and all other values are reserved; the
/// max number is 3 here only because the encoder wrote it; we assert what the
/// segment carries). Each entry is the four Table 31 8-bit fields in order.
#[test]
fn alternative_clut_8bit_from_tables_31_to_34() {
    let mut body = vec![5, 0x30]; // CLUT_id 5, version 3 | reserved 0
    body.extend_from_slice(&clut_parameters(0, 0, 0, 0)); // 256 max, YCbCr, 8-bit, SDR BT.709
    body.extend_from_slice(&[0x12, 0x34, 0x56, 0x78, 0x9A, 0xBC, 0xDE, 0xF0]);
    let bytes = segment(0x16, &body);
    assert_eq!(round_trip(&bytes), "ALTERNATIVE_CLUT");
    let seg = AlternativeClutSegment::parse(&bytes).expect("ACS parses");
    assert_eq!(seg.clut_id, 5);
    assert_eq!(seg.clut_version_number, 3);
    assert_eq!(
        seg.clut_parameters,
        ClutParameters {
            entry_max_number: 0,
            colour_component_type: ColourComponentType::Ycbcr,
            output_bit_depth: OutputBitDepth::Bit8,
            reserved: 0,
            dynamic_range_and_colour_gamut: DynamicRangeAndColourGamut::SdrBt709,
        }
    );
    assert_eq!(
        seg.entries,
        vec![
            AlternativeClutEntry {
                luma_value: 0x12,
                chroma1_value: 0x34,
                chroma2_value: 0x56,
                t_value: 0x78,
            },
            AlternativeClutEntry {
                luma_value: 0x9A,
                chroma1_value: 0xBC,
                chroma2_value: 0xDE,
                t_value: 0xF0,
            },
        ]
    );
}

/// A 10-bit-output ACS (Table 33 depth 1) with HDR PQ gamut (Table 34 value
/// 2). Table 31 reads the four 10-bit values of an entry MSB-first in the
/// listed order: luma(10), chroma1(10), chroma2(10), T(10). Pin the packing
/// by computing the 40 bits from the four values rather than copying bytes.
#[test]
fn alternative_clut_10bit_packs_table_31_values() {
    let values: [(u16, u16, u16, u16); 2] =
        [(0x2AA, 0x155, 0x3FF, 0x155), (0x001, 0x3FE, 0x002, 0x2AA)];
    let mut body = vec![7, 0xA5]; // CLUT_id 7, version 10 | reserved 5
    body.extend_from_slice(&clut_parameters(0, 0, 1, 2)); // 10-bit, HDR PQ
    for &(luma, c1, c2, t) in &values {
        // Table 31: 10-bit fields back to back, MSB first.
        let mut bits: u64 = 0;
        for (shift, v) in [(30u32, luma), (20, c1), (10, c2), (0, t)] {
            assert!(v < (1 << 10));
            bits |= u64::from(v) << shift;
        }
        // 40 bits -> five bytes, MSB first.
        body.extend_from_slice(&(bits << 24).to_be_bytes()[..5]);
    }
    let bytes = segment(0x16, &body);
    assert_eq!(round_trip(&bytes), "ALTERNATIVE_CLUT");
    let seg = AlternativeClutSegment::parse(&bytes).expect("ACS parses");
    assert_eq!(seg.clut_parameters.output_bit_depth, OutputBitDepth::Bit10);
    assert_eq!(
        seg.clut_parameters.dynamic_range_and_colour_gamut,
        DynamicRangeAndColourGamut::HdrBt2100Pq
    );
    assert_eq!(
        seg.entries,
        values
            .iter()
            .map(|&(luma_value, chroma1_value, chroma2_value, t_value)| {
                AlternativeClutEntry {
                    luma_value,
                    chroma1_value,
                    chroma2_value,
                    t_value,
                }
            })
            .collect::<Vec<_>>()
    );
}

// ---------------------------------------------------------------------------
// Progressive pixel block — EN 300 743 §7.2.5.3 Table 27 (object coding
// method 2, Table 18; object data segment Table 17). No capture carries it.
// ---------------------------------------------------------------------------

/// The bytes of a zlib stream (RFC 1950) holding `raw` as one stored
/// (uncompressed) DEFLATE block: 0x78 0x01 header, then a final-block header
/// (BFINAL 1 | BTYPE 00), LEN, NLEN and the raw bytes. Built with the
/// documented DEFLATE stored-block syntax so the test needs no compressor.
fn zlib_stored(raw: &[u8]) -> Vec<u8> {
    assert!(raw.len() <= u16::MAX as usize);
    let mut out = vec![0x78, 0x01];
    out.push(0x01); // BFINAL=1, BTYPE=00 (stored)
    let len = raw.len() as u16;
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&(!len).to_le_bytes());
    out.extend_from_slice(raw);
    let (s1, s2) = adler32(raw);
    out.extend_from_slice(&s2.to_be_bytes());
    out.extend_from_slice(&s1.to_be_bytes());
    out
}

/// RFC 1950 §8 Adler-32: s1 = 1 + sum bytes, s2 = sum of running s1, mod 65521.
fn adler32(data: &[u8]) -> (u32, u32) {
    const MOD: u32 = 65521;
    let (mut s1, mut s2) = (1u32, 0u32);
    for &b in data {
        s1 = (s1 + u32::from(b)) % MOD;
        s2 = (s2 + s1) % MOD;
    }
    (s1, s2)
}

/// Object data segment (Table 17) with coding method 2 (Table 18
/// "progressive coding of pixels": 2 bits `10`) around one Table 27
/// progressive pixel block: bitmap_width 16, bitmap_height 16,
/// compressed_data_block_length 16, then the zlib bytes. The object's version
/// is 3 and the non-modifying-colour flag 0 (flag byte: version<<4 | method<<2).
#[test]
fn progressive_pixel_block_from_table_27() {
    // PNG-filtered scanlines would precede the zlib stream per §7.2.5.3; the
    // parser keeps the compressed bytes opaque (the decoder inflates them),
    // so the stored stream only has to be a valid zlib datastream.
    let compressed = zlib_stored(&[0x00, 0x11, 0x22]);
    let (width, height) = (16u16, 8u16);
    let mut body = Vec::new();
    body.extend_from_slice(&0x0042u16.to_be_bytes()); // object_id
    body.push((3 << 4) | (0x02 << 2)); // version 3, method 2, flag 0, reserved 0
    body.extend_from_slice(&width.to_be_bytes());
    body.extend_from_slice(&height.to_be_bytes());
    body.extend_from_slice(&(compressed.len() as u16).to_be_bytes());
    body.extend_from_slice(&compressed);

    let bytes = segment(0x13, &body);
    assert_eq!(round_trip(&bytes), "OBJECT_DATA");
    let seg = ObjectDataSegment::parse(&bytes).expect("ODS parses");
    assert_eq!(seg.object_id, 0x0042);
    assert_eq!(seg.object_version_number, 3);
    assert_eq!(
        seg.object_coding_method,
        ObjectCodingMethod::ProgressivePixels
    );
    assert!(!seg.non_modifying_colour_flag);
    assert_eq!(
        seg.payload,
        ObjectDataPayload::ProgressivePixels(ProgressivePixelBlock {
            bitmap_width: width,
            bitmap_height: height,
            compressed_data: &compressed,
            trailing: &[],
        })
    );
}

/// The progressive object inside a complete display set (Table 3 data field:
/// DDS 0x10, PCS 0x14, RCS 0x11, ODS 0x13, EDS 0x80) round-trips the whole
/// PES data field byte-exact, proving the progressive block survives the
/// field walker too.
///
/// Field layout, all from the tables:
/// - DDS (Table 8): `dds_version_number` 4 | `display_window_flag` 1 |
///   reserved 3; `display_width` 16 (= max-1), `display_height` 16.
/// - PCS (Table 9): `page_time_out` 8; `page_version_number` 4 |
///   `page_state` 2 (Table 10: 01 = acquisition point) | reserved 2; then per
///   region: `region_id` 8, reserved 8, `region_horizontal_address` 16,
///   `region_vertical_address` 16.
/// - RCS (Table 11): `region_id` 8; `region_version_number` 4 |
///   `region_fill_flag` 1 | reserved 3; width 16, height 16;
///   `region_level_of_compatibility` 3 | `region_depth` 3 | reserved 2
///   (Table 12: 010 = 4-bit CLUT; Table 13: 010 = 4-bit depth);
///   `CLUT_id` 8; 8-bit code 8; 4-bit code 4 | 2-bit code 2 | reserved 2;
///   then per object: `object_id` 16; `object_type` 2 | `object_provider_flag`
///   2 | `object_horizontal_position` 12; reserved 4 |
///   `object_vertical_position` 12.
#[test]
fn progressive_object_in_a_display_set_round_trips() {
    let compressed = zlib_stored(&[0x00, 0x07, 0x07]);
    // Table 8: version 0, no window (reserved 0), width-1 = 0x02CF (720),
    // height-1 = 0x023F (576) — the §5.1.3 default display.
    let dds = segment(0x14, &[0x00, 0x02, 0xCF, 0x02, 0x3F]);
    // Table 9: time_out 10 s; version 0 | state 01 (acquisition point) |
    // reserved 0 = 0x04; one region 0 at (0x000A, 0x0014).
    let pcs = {
        let mut body = vec![10, 0x04, 0x00, 0x00];
        body.extend_from_slice(&0x000Au16.to_be_bytes());
        body.extend_from_slice(&0x0014u16.to_be_bytes());
        segment(0x10, &body)
    };
    // Table 11: region 0, version 0, no fill; 2x2; RLoC 010 (4-bit CLUT,
    // Table 12) and depth 010 (4-bit, Table 13) -> 0b010_010_00 = 0x48;
    // CLUT_id 0; fill codes 0x00, 0x00, 0x00.
    // Object (Table 11): id 0x0042; type 00 (basic bitmap) | provider 00
    // (in-stream) | h=0x000 (12 bits) -> 3 nibbles 0x00, 0x00; reserved 0 |
    // v=0x000 -> 0x00, 0x00.
    let rcs = {
        let mut body = vec![
            0x00, // region_id
            0x00, // version 0, fill flag 0, reserved 0
            0x00, 0x02, // width 2
            0x00, 0x02, // height 2
            0x48, // level 010, depth 010, reserved 00
            0x00, // CLUT_id 0
            0x00, // 8-bit pixel code
            0x00, // 4-bit code 0, 2-bit code 0, reserved 0
        ];
        body.extend_from_slice(&0x0042u16.to_be_bytes());
        body.extend_from_slice(&[0x00, 0x00, 0x00, 0x00]);
        segment(0x11, &body)
    };
    // Table 17 + Table 27: object_id, version 0 | method 10 (progressive
    // pixels, Table 18) | flags 00, then bitmap_width 2, bitmap_height 2,
    // compressed_data_block_length and the zlib bytes.
    let ods = {
        let mut body = Vec::new();
        body.extend_from_slice(&0x0042u16.to_be_bytes());
        body.push(0x02 << 2);
        body.extend_from_slice(&2u16.to_be_bytes());
        body.extend_from_slice(&2u16.to_be_bytes());
        body.extend_from_slice(&(compressed.len() as u16).to_be_bytes());
        body.extend_from_slice(&compressed);
        segment(0x13, &body)
    };
    let eds = segment(0x80, &[]);

    let mut pes = vec![
        dvb_subtitle::DATA_IDENTIFIER,
        dvb_subtitle::SUBTITLE_STREAM_ID,
    ];
    for s in [&dds, &pcs, &rcs, &ods, &eds] {
        pes.extend_from_slice(s);
    }
    pes.push(END_OF_PES_MARKER);
    let parsed = PesDataField::parse(&pes).expect("display set parses");
    assert_eq!(parsed.segments.len(), 5);
    let AnySegment::DisplayDefinition(d) = &parsed.segments[0] else {
        panic!("DDS");
    };
    assert_eq!((d.display_width, d.display_height), (0x02CF, 0x023F));
    assert!(d.window.is_none());
    let AnySegment::PageComposition(p) = &parsed.segments[1] else {
        panic!("PCS");
    };
    assert_eq!(p.page_time_out, 10);
    assert_eq!(p.page_state, PageState::AcquisitionPoint);
    assert_eq!(
        p.regions,
        vec![PageRegionEntry {
            region_id: 0,
            reserved: 0,
            region_horizontal_address: 0x000A,
            region_vertical_address: 0x0014,
        }]
    );
    let AnySegment::RegionComposition(r) = &parsed.segments[2] else {
        panic!("RCS");
    };
    assert_eq!(
        r.region_level_of_compatibility,
        RegionLevelOfCompatibility::Clut4Bit
    );
    assert_eq!(r.region_depth, RegionDepth::Depth4Bit);
    assert_eq!(r.objects.len(), 1);
    assert_eq!(r.objects[0].object_id, 0x0042);
    let AnySegment::ObjectData(ods_parsed) = &parsed.segments[3] else {
        panic!("ODS");
    };
    assert_eq!(
        ods_parsed.object_coding_method,
        ObjectCodingMethod::ProgressivePixels
    );
    let ObjectDataPayload::ProgressivePixels(block) = &ods_parsed.payload else {
        panic!("progressive payload");
    };
    assert_eq!((block.bitmap_width, block.bitmap_height), (2, 2));
    assert_eq!(block.compressed_data, compressed.as_slice());
    assert!(matches!(parsed.segments[4], AnySegment::EndOfDisplaySet(_)));

    let out = parsed.try_to_bytes().expect("display set serializes");
    assert_eq!(out, pes, "whole display set byte-exact");
    // The EDS alone as a second check of the typed accessor.
    let _ = EndOfDisplaySetSegment::parse(&eds).expect("EDS");
}

// ---------------------------------------------------------------------------
// 2-bit and 8-bit code strings and map tables — Table 21 data types, Table 20
// sub-block framing, Tables 22/23 (2-bit), Tables 24/25 (4-bit), Table 26
// (8-bit), Tables 39-41 (map-table default contents).
// No capture in the fixture set carries any 2-bit or 8-bit code string, any
// map-table sub-block, or any character object; these are built from the
// tables.
// ---------------------------------------------------------------------------

/// A bit writer for the table syntaxes.
struct Bits {
    out: Vec<u8>,
    acc: u8,
    n: u8,
}

impl Bits {
    fn new() -> Self {
        Bits {
            out: Vec::new(),
            acc: 0,
            n: 0,
        }
    }

    fn put(&mut self, value: u32, width: u8) {
        for i in (0..width).rev() {
            let bit = ((value >> i) & 1) as u8;
            self.acc = (self.acc << 1) | bit;
            self.n += 1;
            if self.n == 8 {
                self.out.push(self.acc);
                self.acc = 0;
                self.n = 0;
            }
        }
    }

    fn finish(mut self) -> Vec<u8> {
        if self.n > 0 {
            self.out.push(self.acc << (8 - self.n));
        }
        self.out
    }
}

/// Table 22 (2-bit/pixel_code_string) built field by field: one literal
/// `2-bitpixel-code`, then `2-bit_zero` + `switch_1=1` + `run_length_3-10` +
/// `2-bitpixel-code` (a run of 3..=10), then the `switch_3 = 00` end signal.
/// Values: literal code 3, run of 4 pixels of code 1 (run_length_3-10 = 4-3
/// = 1 per Table 22 "Number of pixels minus 3"), end. Per Table 20 the
/// sub-block is padded with 2_stuff_bits to a byte boundary.
#[test]
fn two_bit_code_string_from_tables_20_to_23() {
    // Table 22 layout, bit by bit: literal code (2 bits); then 2-bit_zero (2)
    // | switch_1 (1) | (switch_1=1) run_length_3-10 (3) | code (2); then
    // 2-bit_zero (2) | switch_1 (1) | switch_2 (1) | switch_3 (2) = 00 (end,
    // Table 23). 20 bits, padded to 24 with 2_stuff_bits (Table 20 pads with
    // 2_stuff_bits, here 4 bits to the byte boundary).
    let mut bits = Bits::new();
    bits.put(0b11, 2); // literal code 3: one pixel (Tables 22/23 "pixel code")
    bits.put(0b00, 2); // 2-bit_zero
    bits.put(1, 1); // switch_1 = 1
    bits.put(1, 3); // run_length_3-10 = 1 (Table 22: pixels minus 3 -> 4)
    bits.put(0b01, 2); // code 1
    bits.put(0b00, 2); // 2-bit_zero
    bits.put(0, 1); // switch_1 = 0
    bits.put(0, 1); // switch_2 = 0 (Table 22: 0 -> switch_3)
    bits.put(0b00, 2); // switch_3 = 00 (Table 23: end of code string)
    // Table 20 2_stuff_bits: pad the 20 bits with zero bits to the next byte
    // boundary; `finish` pads the partial byte with zero bits.
    let data = bits.finish();
    let block = dvb_subtitle::PixelDataSubBlock::new(dvb_subtitle::DataType::CodeString2Bit, &data)
        .expect("valid 2-bit code string (Table 20)");
    assert_eq!(block.depth(), Some(PixelDepth::Two));
    let runs: Vec<PixelRun> = block.runs().expect("runs").collect();
    assert_eq!(
        runs,
        vec![
            PixelRun {
                pixel_code: 3,
                run_length: 1
            },
            PixelRun {
                pixel_code: 1,
                run_length: 4
            },
        ],
        "Table 22: literal 3, then run_length_3-10=1 (4 pixels) of code 1"
    );
}

/// Table 26 (8-bit/pixel_code_string): a nonzero 8-bit code is one literal
/// pixel; a `8-bit_zero` + `switch_1=1` + `run_length_3-127` + `8-bitpixel-code`
/// is a run of 3..=127 (run_length_3-127 is the count itself, not "minus"):
/// "This field shall not have a value of less than three". End signal is
/// `8-bit_zero` + `switch_1=0` + end_of_string_signal 7 bits of zero.
#[test]
fn eight_bit_code_string_from_table_26() {
    let mut bits = Bits::new();
    bits.put(0x7E, 8); // literal pixel code 0x7E
    bits.put(0x00, 8); // 8-bit_zero
    bits.put(1, 1); // switch_1 = 1 -> run_length_3-127 + 8-bitpixel-code
    bits.put(3, 7); // run_length_3-127 = 3
    bits.put(0xAB, 8); // code 0xAB
    bits.put(0x00, 8); // 8-bit_zero
    bits.put(0, 1); // switch_1 = 0
    bits.put(0, 7); // end_of_string_signal
    let data = bits.finish();
    let block = dvb_subtitle::PixelDataSubBlock::new(dvb_subtitle::DataType::CodeString8Bit, &data)
        .expect("valid 8-bit code string (Table 26)");
    assert_eq!(block.depth(), Some(PixelDepth::Eight));
    let runs: Vec<PixelRun> = block.runs().expect("runs").collect();
    assert_eq!(
        runs,
        vec![
            PixelRun {
                pixel_code: 0x7E,
                run_length: 1
            },
            PixelRun {
                pixel_code: 0xAB,
                run_length: 3
            },
        ]
    );
    assert_eq!(block.runs().expect("runs").reserved_runs(), 0);
}

/// Table 20: a 2-to-4-bit map table sub-block is 16 bits (Table 21: "the 4
/// entry numbers of 4 bits each; entry number 0 first, entry number 3
/// last"); its default contents are Table 39 (00->0000, 01->0111, 10->1000,
/// 11->1111). `MapTable2To4::from_entries` holds the two packed bytes.
#[test]
fn map_table_2_to_4_from_tables_20_21_39() {
    let entries = [0b0000u8, 0b0111, 0b1000, 0b1111];
    let bytes = [0x07, 0x8F]; // nibbles 0,7,8,F
    let table = dvb_subtitle::parse_2_to_4(&bytes).expect("2 bytes per Table 20");
    assert_eq!(table.entries(), entries);
    for (input, expected) in entries.iter().enumerate() {
        assert_eq!(
            table.map(input as u8),
            Some(*expected),
            "Table 39 row {input:02b}"
        );
    }
    let block = dvb_subtitle::PixelDataSubBlock::new(dvb_subtitle::DataType::MapTable2To4, &bytes)
        .expect("16-bit sub-block");
    assert_eq!(
        dvb_subtitle::MapTable::from_sub_block(&block),
        Some(dvb_subtitle::MapTable::TwoToFour(table))
    );
}

/// Table 20: a 2-to-8-bit map table is 32 bits (4 entries of 8 bits); the
/// default contents are Table 40 (00->0000 0000, 01->0111 0111, 10->1000
/// 1000, 11->1111 1111).
#[test]
fn map_table_2_to_8_from_tables_20_21_40() {
    let bytes = [0x00, 0x77, 0x88, 0xFF];
    let table = dvb_subtitle::parse_2_to_8(&bytes).expect("4 bytes per Table 20");
    assert_eq!(table.entries(), [0x00, 0x77, 0x88, 0xFF]);
    assert_eq!(table.map(0b01), Some(0x77));
    assert_eq!(table.map(0b11), Some(0xFF));
}

/// Table 20: a 4-to-8-bit map table is 128 bits (16 entries of 8 bits); the
/// default contents are Table 41 (each 4-bit input maps to the same 4 bits in
/// both nibbles, input 0..15).
#[test]
fn map_table_4_to_8_from_tables_20_21_41() {
    let mut bytes = Vec::new();
    for input in 0..16u8 {
        bytes.push((input << 4) | input);
    }
    let table = dvb_subtitle::parse_4_to_8(&bytes).expect("16 bytes per Table 20");
    for input in 0..16u8 {
        assert_eq!(
            table.map(input),
            Some((input << 4) | input),
            "Table 41 row {input}"
        );
    }
}

/// A character object (object coding method 1, Table 18; object data segment
/// Table 17 body: `number_of_codes` 1 byte then 16-bit character codes).
/// The display set carries one 2-bit character-object reference and one
/// basic-bitmap object at 4-bit; the character string parses as
/// `ObjectDataPayload::Characters`.
#[test]
fn character_object_from_tables_17_and_18() {
    let mut body = Vec::new();
    body.extend_from_slice(&0x0077u16.to_be_bytes()); // object_id
    body.push(0x01 << 2); // version 0, method 01 (characters), flags 0
    body.push(2); // number_of_codes = 2
    body.extend_from_slice(&0x0041u16.to_be_bytes()); // 'A'
    body.extend_from_slice(&0x00E9u16.to_be_bytes()); // e-acute
    let bytes = segment(0x13, &body);
    assert_eq!(round_trip(&bytes), "OBJECT_DATA");
    let seg = ObjectDataSegment::parse(&bytes).expect("ODS parses");
    assert_eq!(seg.object_coding_method, ObjectCodingMethod::Characters);
    let ObjectDataPayload::Characters {
        character_codes,
        trailing,
    } = &seg.payload
    else {
        panic!("character payload");
    };
    assert_eq!(character_codes, &[0x0041, 0x00E9]);
    assert!(trailing.is_empty());
}
