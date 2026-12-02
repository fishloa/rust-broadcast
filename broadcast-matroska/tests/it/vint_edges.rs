//! VINT edge cases: every width, the unknown size at every width, and the
//! reserved all-one identifiers (RFC 8794 §4–§6).

use broadcast_core::ParsePrefix;
use broadcast_matroska::Error;
use broadcast_matroska::ebml::{ElementHeader, ElementId, VintSize, VintWidth};

#[test]
fn every_element_id_width_round_trips() {
    for raw in [0x81u32, 0x407F, 0x203FFF, 0x101F_FFFF] {
        let id = ElementId::try_from_raw(raw).unwrap();
        let mut out = [0u8; 4];
        let written = id.write(&mut out).unwrap();
        assert_eq!(written, id.octets());
        let (back, used) = ElementId::parse_prefix(&out[..written]).unwrap();
        assert_eq!(used, written);
        assert_eq!(back, id);
    }
}

#[test]
fn reserved_all_ones_ids_are_refused() {
    for raw in [0xFFu32, 0x7FFF, 0x3F_FFFF, 0x1FFF_FFFF] {
        assert!(
            ElementId::try_from_raw(raw).is_err(),
            "0x{raw:X} must be refused"
        );
    }
    // ChapterDisplay's 0x80 is the Matroska exception to RFC 8794 §5.
    assert!(ElementId::try_from_raw(0x80).is_ok());
    // A five-octet id is outside the four octets this crate reads.
    assert_eq!(
        ElementId::parse_prefix(&[0x08, 0, 0, 0, 0x01]),
        Err(Error::element_id_width(5))
    );
}

#[test]
fn unknown_size_is_preserved_at_every_width() {
    for width in 1..=8usize {
        let size = VintSize::Unknown {
            width: VintWidth::try_new(width).unwrap(),
        };
        let mut out = [0u8; 8];
        let written = size.write(&mut out).unwrap();
        assert_eq!(written, width);
        let (back, used) = VintSize::parse_prefix(&out[..width]).unwrap();
        assert_eq!(used, width);
        assert_eq!(back, size);
        assert!(back.is_unknown());
    }
}

#[test]
fn known_sizes_keep_their_encoded_width() {
    for width in 1..=8usize {
        let value = 3u64;
        let size = VintSize::Known {
            value,
            width: VintWidth::try_new(width).unwrap(),
        };
        let mut out = [0u8; 8];
        let written = size.write(&mut out).unwrap();
        assert_eq!(written, width);
        let (back, _) = VintSize::parse_prefix(&out[..width]).unwrap();
        assert_eq!(back, size);
        assert_eq!(back.value(), Some(value));
    }
}

#[test]
fn a_zero_first_octet_is_not_a_vint() {
    assert_eq!(ElementId::parse_prefix(&[0x00]), Err(Error::VintZeroStart));
    assert_eq!(VintSize::parse_prefix(&[0x00]), Err(Error::VintZeroStart));
}

#[test]
fn element_header_round_trips_through_parse_and_serialize() {
    let bytes = [0x18u8, 0x53, 0x80, 0x67, 0x01, 0, 0, 0, 0, 0x01, 0x67, 0x02];
    let (header, used) = ElementHeader::parse_prefix(&bytes).unwrap();
    assert_eq!(used, bytes.len());
    let mut out = [0u8; 12];
    let written = header.write(&mut out).unwrap();
    assert_eq!(&out[..written], &bytes);
}

const ID_WIDTH_BOUNDS: [(u32, u32); 4] = [
    (0x80, 0xFE),
    (0x407F, 0x7FFE),
    (0x203FFF, 0x3FFFFE),
    (0x101F_FFFF, 0x1FFF_FFFE),
];

fn id_survives_write_then_parse(raw: u32) -> bool {
    let Ok(id) = ElementId::try_from_raw(raw) else {
        return true;
    };
    let mut out = [0u8; 4];
    let written = id.write(&mut out).unwrap();
    ElementId::parse_prefix(&out[..written]) == Ok((id, written))
}

#[test]
fn an_id_whose_marker_is_not_its_width_is_refused() {
    for raw in [
        0x8123u32,
        0x0100,
        0x2123,
        0x4001_0000,
        0x8000_0000,
        0x0000_0000,
    ] {
        assert!(
            matches!(
                ElementId::try_from_raw(raw),
                Err(Error::InvalidElementId { value, .. }) if value == raw
            ),
            "0x{raw:X}"
        );
    }
}

#[test]
fn id_width_boundaries_are_accepted_and_one_past_is_refused() {
    for (low, high) in ID_WIDTH_BOUNDS {
        assert_eq!(ElementId::try_from_raw(low).unwrap().value(), low);
        assert_eq!(ElementId::try_from_raw(high).unwrap().value(), high);
        assert!(
            ElementId::try_from_raw(high + 1).is_err(),
            "0x{:X}",
            high + 1
        );
    }
}

#[test]
fn every_constructible_id_survives_write_then_parse() {
    for raw in 0..=0x2_0000u32 {
        assert!(id_survives_write_then_parse(raw), "0x{raw:X}");
    }
    let mut state = 0x9E37_79B9u32;
    for _ in 0..200_000 {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        assert!(id_survives_write_then_parse(state), "0x{state:X}");
    }
    for (low, high) in ID_WIDTH_BOUNDS {
        for raw in [low - 1, low, low + 1, high - 1, high, high + 1] {
            assert!(id_survives_write_then_parse(raw), "0x{raw:X}");
        }
    }
}

fn size_survives_write_then_parse(value: u64) -> bool {
    let Ok(size) = VintSize::minimal(value) else {
        return true;
    };
    let mut out = [0u8; 8];
    let written = size.write(&mut out).unwrap();
    VintSize::parse_prefix(&out[..written]) == Ok((size, written)) && size.value() == Some(value)
}

#[test]
fn a_value_that_would_encode_as_the_unknown_marker_takes_one_more_octet() {
    for width in 1..8usize {
        let marker_value = (1u64 << (7 * width)) - 1;
        assert_eq!(
            VintSize::minimal(marker_value - 1).unwrap().width().get(),
            width
        );
        assert_eq!(
            VintSize::minimal(marker_value).unwrap().width().get(),
            width + 1
        );
    }
}

#[test]
fn the_widest_marker_value_and_beyond_have_no_known_encoding() {
    let marker_value = (1u64 << 56) - 1;
    assert!(VintSize::minimal(marker_value - 1).is_ok());
    assert_eq!(VintSize::minimal(marker_value), Err(Error::SizeOverflow));
    assert_eq!(
        VintSize::minimal(marker_value + 1),
        Err(Error::SizeOverflow)
    );
    assert_eq!(VintSize::minimal(u64::MAX), Err(Error::SizeOverflow));
}

#[test]
fn a_known_size_equal_to_its_widths_marker_value_is_not_written() {
    let mut out = [0u8; 8];
    for width in 1..=8usize {
        let size = VintSize::Known {
            value: (1u64 << (7 * width)) - 1,
            width: VintWidth::try_new(width).unwrap(),
        };
        assert_eq!(
            size.write(&mut out),
            Err(Error::SizeOverflow),
            "width {width}"
        );
    }
}

#[test]
fn every_known_size_round_trips_and_never_reads_back_unknown() {
    for value in 0..=0x2_0000u64 {
        assert!(size_survives_write_then_parse(value), "{value}");
    }
    for width in 1..=8u32 {
        let marker_value = (1u64 << (7 * width)) - 1;
        for value in [
            marker_value - 2,
            marker_value - 1,
            marker_value,
            marker_value + 1,
        ] {
            assert!(size_survives_write_then_parse(value), "{value}");
        }
    }
    let mut state = 0x2545_F491_4F6C_DD1Du64;
    for _ in 0..200_000 {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        for value in [state, state >> 8, state >> 24, state >> 40] {
            assert!(size_survives_write_then_parse(value), "{value}");
        }
    }
}
