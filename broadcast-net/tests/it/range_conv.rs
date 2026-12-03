//! `ByteRange` against the DASH manifest syntax type: a closed range resolves,
//! and a form that names no resolved range is refused.

#[cfg(feature = "dash")]
#[test]
fn a_closed_dash_range_resolves_to_a_byte_range() {
    use broadcast_core::range::ByteRange;
    use broadcast_dash::ByteRangeSpec;
    use broadcast_net::range_conv::byte_range_from_spec;

    let range = byte_range_from_spec(ByteRangeSpec::new(50, 149)).expect("closed range");
    assert_eq!(range, ByteRange::new(50, 100));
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
