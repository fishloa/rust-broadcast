//! CLUT to RGBA conversion (EN 300 743 §7.2.4, Table 16), on hand-built
//! entries and on the CLUT definitions of the real captures.

use broadcast_core::Parse;
use dvb_subtitle::{AnySegment, ClutDefinitionSegment, ClutEntry, PesDataField, PixelDepth};

use super::fixture_subtitle::{CAPTURES, TNT_5W, subtitle_pes_of};

fn entry(id: u8, full: bool, y: u8, cr: u8, cb: u8, t: u8) -> ClutEntry {
    ClutEntry {
        clut_entry_id: id,
        flag_2bit: true,
        flag_4bit: false,
        flag_8bit: false,
        reserved_flags: 0,
        full_range_flag: full,
        y_value: y,
        cr_value: cr,
        cb_value: cb,
        t_value: t,
    }
}

#[test]
fn zero_y_is_fully_transparent_whatever_the_chroma() {
    assert_eq!(entry(0, true, 0, 128, 128, 0).rgba(), [0, 0, 0, 0]);
    assert_eq!(entry(0, true, 0, 240, 16, 0).rgba(), [0, 0, 0, 0]);
}

#[test]
fn full_range_white_is_opaque_and_near_white() {
    let [r, g, b, a] = entry(1, true, 235, 128, 128, 0).rgba();
    assert!(r > 200 && g > 200 && b > 200, "got {r},{g},{b}");
    assert_eq!(a, 255);
}

#[test]
fn studio_white_is_opaque_white() {
    assert_eq!(
        entry(1, true, 235, 128, 128, 0).rgba(),
        [255, 255, 255, 255]
    );
}

#[test]
fn studio_black_is_opaque_black() {
    assert_eq!(entry(1, true, 16, 128, 128, 0).rgba(), [0, 0, 0, 255]);
}

#[test]
fn bt601_red() {
    assert_eq!(entry(1, true, 81, 240, 90, 0).rgba(), [255, 0, 0, 255]);
}

#[test]
fn reduced_range_components_are_msbs() {
    assert_eq!(
        entry(1, false, 0x3F, 0x08, 0x08, 0x03).rgba(),
        [255, 255, 255, 63]
    );
}

#[test]
fn reduced_range_chroma_centre_is_neutral() {
    let [r, g, b, _] = entry(1, false, 0x20, 0x08, 0x08, 0).rgba();
    assert!(r == g && g == b, "{r},{g},{b}");
}

#[test]
fn full_t_max_is_alpha_zero_and_t100_is_155() {
    assert_eq!(entry(1, true, 128, 128, 128, 255).rgba()[3], 0);
    assert_eq!(entry(1, true, 128, 128, 128, 100).rgba()[3], 155);
}

#[test]
fn an_undefined_code_returns_the_section_10_default() {
    let mut clut = real_clut();
    let first = clut.entries[0].clone();
    clut.entries.truncate(1);
    let depth = [PixelDepth::Two, PixelDepth::Four, PixelDepth::Eight]
        .into_iter()
        .find(|d| first.applies_to(*d))
        .expect("entry loads into some CLUT");
    assert_eq!(clut.rgba(first.clut_entry_id, depth), first.rgba());
    let missing = first.clut_entry_id.wrapping_add(1);
    assert_eq!(
        clut.rgba(missing, depth),
        dvb_subtitle::default_clut_rgba(depth, missing)
    );
    let other = [PixelDepth::Two, PixelDepth::Four, PixelDepth::Eight]
        .into_iter()
        .find(|d| !first.applies_to(*d))
        .expect("entry does not load into every CLUT");
    assert_eq!(
        clut.rgba(first.clut_entry_id, other),
        dvb_subtitle::default_clut_rgba(other, first.clut_entry_id)
    );
}

#[test]
fn an_undefined_entry_at_each_depth_returns_the_table_36_37_38_value() {
    use dvb_subtitle::{default_clut_4_rgba, default_clut_16_rgba, default_clut_256_rgba};
    // A CLUT with only one 8-bit entry defined at id 0.
    let mut clut = real_clut();
    clut.entries.clear();
    let mut defined = entry(0, true, 81, 240, 90, 0); // BT.601 red
    defined.flag_2bit = false;
    defined.flag_4bit = false;
    defined.flag_8bit = true;
    clut.entries.push(defined.clone());
    assert_eq!(clut.rgba(0, PixelDepth::Eight), [255, 0, 0, 255]);
    // Undefined 8-bit code 0x11: default is red, opaque (not transparent).
    assert_eq!(
        clut.rgba(0x11, PixelDepth::Eight),
        default_clut_256_rgba(0x11)
    );
    assert_eq!(clut.rgba(0x11, PixelDepth::Eight), [255, 0, 0, 255]);
    // Undefined 4-bit code 1: default is red, opaque.
    assert_eq!(clut.rgba(1, PixelDepth::Four), default_clut_16_rgba(1));
    assert_eq!(clut.rgba(1, PixelDepth::Four), [255, 0, 0, 255]);
    // Undefined 2-bit code 3: default is mid grey, opaque.
    assert_eq!(clut.rgba(3, PixelDepth::Two), default_clut_4_rgba(3));
    assert_eq!(clut.rgba(3, PixelDepth::Two), [128, 128, 128, 255]);
    // A defined entry at its depth still returns its own colour.
    assert_eq!(clut.rgba(0, PixelDepth::Eight), defined.rgba());
}

fn real_clut() -> ClutDefinitionSegment {
    for (path, pids) in CAPTURES.iter().copied().chain([TNT_5W]) {
        for &pid in pids {
            for (_, payload) in subtitle_pes_of(path, pid) {
                let Ok(field) = PesDataField::parse(&payload) else {
                    continue;
                };
                for seg in field.segments {
                    if let AnySegment::ClutDefinition(clut) = seg
                        && !clut.entries.is_empty()
                    {
                        return clut;
                    }
                }
            }
        }
    }
    panic!("no capture carries a CLUT definition");
}

#[test]
fn every_entry_of_a_real_clut_resolves_through_its_segment() {
    let clut = real_clut();
    assert!(
        clut.entries.len() >= 2,
        "need two entries to tell them apart"
    );
    let mut visible = 0;
    for e in &clut.entries {
        for depth in [PixelDepth::Two, PixelDepth::Four, PixelDepth::Eight] {
            if e.applies_to(depth) {
                let expected = clut
                    .entries
                    .iter()
                    .find(|x| x.clut_entry_id == e.clut_entry_id && x.applies_to(depth))
                    .expect("entry itself")
                    .rgba();
                assert_eq!(clut.rgba(e.clut_entry_id, depth), expected);
            }
        }
        if e.rgba()[3] != 0 {
            visible += 1;
        }
    }
    assert!(visible >= 1, "a real CLUT has at least one visible colour");
}

#[test]
fn sub_block_depth_follows_its_code_string_type() {
    use dvb_subtitle::{DataType, PixelDataSubBlock};
    let depth = |data_type, data: &[u8]| {
        PixelDataSubBlock::new(data_type, data)
            .expect("valid sub-block")
            .depth()
    };
    assert_eq!(
        depth(DataType::CodeString2Bit, &[0x00]),
        Some(PixelDepth::Two)
    );
    assert_eq!(
        depth(DataType::CodeString4Bit, &[0x00]),
        Some(PixelDepth::Four)
    );
    assert_eq!(
        depth(DataType::CodeString8Bit, &[0x00, 0x00]),
        Some(PixelDepth::Eight)
    );
    assert_eq!(depth(DataType::EndOfLine, &[]), None);
    assert_eq!(depth(DataType::MapTable2To4, &[0x00, 0x00]), None);
}

#[test]
fn resolved_clut_before_any_definition_is_the_section_10_default() {
    let clut = dvb_subtitle::ResolvedClut::new(7);
    assert_eq!(clut.clut_id(), 7);
    for code in 0..=u8::MAX {
        assert_eq!(
            clut.rgba(PixelDepth::Eight, code),
            dvb_subtitle::default_clut_256_rgba(code.into())
        );
    }
    for code in 0..16u8 {
        assert_eq!(
            clut.rgba(PixelDepth::Four, code),
            dvb_subtitle::default_clut_16_rgba(code.into())
        );
    }
    for code in 0..4u8 {
        assert_eq!(
            clut.rgba(PixelDepth::Two, code),
            dvb_subtitle::default_clut_4_rgba(code.into())
        );
    }
    assert_eq!(clut.rgba(PixelDepth::Two, 3), [128, 128, 128, 255]);
    assert_eq!(clut.rgba(PixelDepth::Four, 1), [255, 0, 0, 255]);
    assert_eq!(clut.rgba(PixelDepth::Eight, 0x11), [255, 0, 0, 255]);
}

#[test]
fn a_real_cds_redefines_exactly_its_entries_and_keeps_the_rest_at_default() {
    let mut updated = 0;
    for (path, pids) in CAPTURES.iter().copied().chain([TNT_5W]) {
        for &pid in pids {
            for (_, payload) in subtitle_pes_of(path, pid) {
                let Ok(field) = PesDataField::parse(&payload) else {
                    continue;
                };
                for seg in field.segments {
                    let AnySegment::ClutDefinition(cds) = seg else {
                        continue;
                    };
                    if cds.entries.is_empty() {
                        continue;
                    }
                    let mut clut = dvb_subtitle::ResolvedClut::new(cds.clut_id);
                    clut.apply(&cds);
                    for code in 0..=u8::MAX {
                        let expected = cds
                            .entries
                            .iter()
                            .rev()
                            .find(|e| e.flag_8bit && e.clut_entry_id == code)
                            .map_or_else(
                                || dvb_subtitle::default_clut_256_rgba(code.into()),
                                ClutEntry::rgba,
                            );
                        assert_eq!(
                            clut.rgba(PixelDepth::Eight, code),
                            expected,
                            "8-bit {path} pid {pid:#06X} code {code:#04X}"
                        );
                    }
                    for code in 0..16u8 {
                        let expected = cds
                            .entries
                            .iter()
                            .rev()
                            .find(|e| e.flag_4bit && e.clut_entry_id == code)
                            .map_or_else(
                                || dvb_subtitle::default_clut_16_rgba(code.into()),
                                ClutEntry::rgba,
                            );
                        assert_eq!(
                            clut.rgba(PixelDepth::Four, code),
                            expected,
                            "4-bit {path} pid {pid:#06X} code {code:#04X}"
                        );
                    }
                    for code in 0..4u8 {
                        let expected = cds
                            .entries
                            .iter()
                            .rev()
                            .find(|e| e.flag_2bit && e.clut_entry_id == code)
                            .map_or_else(
                                || dvb_subtitle::default_clut_4_rgba(code.into()),
                                ClutEntry::rgba,
                            );
                        assert_eq!(
                            clut.rgba(PixelDepth::Two, code),
                            expected,
                            "2-bit {path} pid {pid:#06X} code {code:#04X}"
                        );
                    }
                    let defined_8 = cds.entries.iter().filter(|e| e.flag_8bit).count();
                    assert!(defined_8 < 256, "a real CDS never defines all 256 entries");
                    updated += 1;
                }
            }
        }
    }
    assert!(updated >= 1, "no capture carries a CLUT definition");
}

#[test]
fn partial_redefinition_keeps_undefined_entries_at_default() {
    let mut full = entry(0, true, 235, 128, 128, 0);
    full.flag_2bit = false;
    full.flag_4bit = true;
    full.flag_8bit = true;
    let mut reduced = entry(1, false, 0x10, 8, 8, 0);
    reduced.flag_2bit = true;
    reduced.flag_4bit = false;
    reduced.flag_8bit = false;
    let mut cds = real_clut();
    cds.entries = vec![full.clone(), reduced.clone()];
    let expected_full = full.rgba();
    let expected_reduced = reduced.rgba();
    let mut clut = dvb_subtitle::ResolvedClut::new(cds.clut_id);
    let before = clut.clone();
    clut.apply(&cds);
    assert_eq!(clut.rgba(PixelDepth::Four, 0), expected_full);
    assert_eq!(clut.rgba(PixelDepth::Eight, 0), expected_full);
    assert_eq!(clut.rgba(PixelDepth::Two, 1), expected_reduced);
    for code in 0..=u8::MAX {
        if code != 0 {
            assert_eq!(
                clut.rgba(PixelDepth::Eight, code),
                before.rgba(PixelDepth::Eight, code)
            );
        }
    }
    for code in 0..16u8 {
        if code != 0 {
            assert_eq!(
                clut.rgba(PixelDepth::Four, code),
                before.rgba(PixelDepth::Four, code)
            );
        }
    }
    for code in 0..4u8 {
        if code != 1 {
            assert_eq!(
                clut.rgba(PixelDepth::Two, code),
                before.rgba(PixelDepth::Two, code)
            );
        }
    }
    assert_eq!(clut.rgba(PixelDepth::Two, 3), [128, 128, 128, 255]);
}

#[test]
fn an_index_beyond_the_depths_table_is_fully_transparent_from_every_lookup() {
    use dvb_subtitle::{
        ResolvedClut, default_clut_4_rgba, default_clut_16_rgba, default_clut_256_rgba,
        default_clut_rgba,
    };
    let transparent = [0, 0, 0, 0];
    // 2-bit CLUT has 4 entries (Table 38): 4 and 255 address none.
    for index in [4u8, 5, 255] {
        assert_eq!(
            default_clut_4_rgba(u32::from(index)),
            transparent,
            "default 4 index {index}"
        );
        assert_eq!(default_clut_rgba(PixelDepth::Two, index), transparent);
        assert_eq!(
            ResolvedClut::default_rgba(PixelDepth::Two, index),
            transparent
        );
        assert_eq!(
            ResolvedClut::new(0).rgba(PixelDepth::Two, index),
            transparent
        );
        let mut clut = real_clut();
        clut.entries.clear();
        assert_eq!(
            clut.rgba(index, PixelDepth::Two),
            transparent,
            "CDS 2-bit index {index}"
        );
    }
    // 4-bit CLUT has 16 entries (Table 37): 16 and beyond address none.
    for index in [16u8, 255] {
        assert_eq!(default_clut_16_rgba(u32::from(index)), transparent);
        assert_eq!(default_clut_rgba(PixelDepth::Four, index), transparent);
        assert_eq!(
            ResolvedClut::default_rgba(PixelDepth::Four, index),
            transparent
        );
        assert_eq!(
            ResolvedClut::new(0).rgba(PixelDepth::Four, index),
            transparent
        );
        assert_eq!(real_clut().rgba(index, PixelDepth::Four), transparent);
    }
    // In-range defaults stay unchanged.
    assert_eq!(default_clut_4_rgba(1), [255, 255, 255, 255]);
    assert_eq!(default_clut_16_rgba(15), [128, 128, 128, 255]);
    assert_eq!(default_clut_256_rgba(0x11), [255, 0, 0, 255]);
    assert_eq!(default_clut_rgba(PixelDepth::Two, 3), [128, 128, 128, 255]);
    assert_eq!(default_clut_rgba(PixelDepth::Four, 1), [255, 0, 0, 255]);
    assert_eq!(default_clut_rgba(PixelDepth::Eight, 0x11), [255, 0, 0, 255]);
}
