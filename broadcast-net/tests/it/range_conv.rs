//! `ByteRange` against the manifest syntax types: a closed range round-trips,
//! and a manifest form that names no resolved range is refused.

#[cfg(feature = "dash")]
#[test]
fn a_dash_range_and_a_byte_range_round_trip() {
    use broadcast_core::range::ByteRange;
    use broadcast_dash::ByteRangeSpec;
    use broadcast_net::range_conv::{byte_range_from_spec, spec_from_byte_range};

    let spec = ByteRangeSpec::new(50, 149);
    let range = byte_range_from_spec(spec).expect("closed range");
    assert_eq!(range, ByteRange::new(50, 100));
    assert_eq!(spec_from_byte_range(range), Ok(spec));
}

#[cfg(feature = "dash")]
#[test]
fn an_open_ended_dash_range_is_refused() {
    use broadcast_dash::ByteRangeSpec;
    use broadcast_net::range_conv::byte_range_from_spec;

    let mut open = ByteRangeSpec::new(50, 149);
    open.last = None;
    assert!(byte_range_from_spec(open).is_err());
}

#[cfg(feature = "dash")]
#[test]
fn an_empty_range_has_no_dash_form() {
    use broadcast_core::range::ByteRange;
    use broadcast_net::range::InclusiveRangeError;
    use broadcast_net::range_conv::spec_from_byte_range;

    assert_eq!(
        spec_from_byte_range(ByteRange::new(5, 0)),
        Err(InclusiveRangeError::Empty { offset: 5 })
    );
}

#[cfg(feature = "hls")]
#[test]
fn an_hls_sub_range_and_a_byte_range_round_trip() {
    use broadcast_core::range::ByteRange;
    use broadcast_hls::SubRange;
    use broadcast_net::range_conv::{byte_range_from_sub_range, sub_range_from_byte_range};

    let sub = SubRange {
        length: 100,
        offset: Some(50),
    };
    let range = byte_range_from_sub_range(sub).expect("an offset");
    assert_eq!(range, ByteRange::new(50, 100));
    assert_eq!(sub_range_from_byte_range(range), sub);
}

#[cfg(feature = "hls")]
#[test]
fn an_hls_sub_range_without_an_offset_is_refused() {
    use broadcast_hls::SubRange;
    use broadcast_net::range_conv::{MissingOffset, byte_range_from_sub_range};

    let continued = SubRange {
        length: 100,
        offset: None,
    };
    assert!(matches!(
        byte_range_from_sub_range(continued),
        Err(MissingOffset { .. })
    ));
}

#[cfg(feature = "hls")]
#[test]
fn a_zero_length_hls_sub_range_is_an_empty_range() {
    use broadcast_hls::SubRange;
    use broadcast_net::range_conv::byte_range_from_sub_range;

    let empty = SubRange {
        length: 0,
        offset: Some(7),
    };
    let range = byte_range_from_sub_range(empty).expect("an offset");
    assert!(range.is_empty());
    assert_eq!(range.offset(), 7);
}
