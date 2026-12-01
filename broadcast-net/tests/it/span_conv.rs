//! `ByteSpan` against the manifest `ByteRange` types: a closed range
//! round-trips, and a range that names no span is refused.

#[cfg(feature = "dash")]
#[test]
fn a_dash_byte_range_and_a_byte_span_round_trip() {
    use broadcast_dash::ByteRange;
    use broadcast_net::range::ByteSpan;

    let range = ByteRange::new(50, 149);
    let span = ByteSpan::try_from(range).expect("closed range");
    assert_eq!(span.offset, 50);
    assert_eq!(span.len.get(), 100);
    assert_eq!(ByteRange::from(span), range);
}

#[cfg(feature = "dash")]
#[test]
fn an_open_ended_dash_range_is_refused() {
    use broadcast_dash::ByteRange;
    use broadcast_net::range::ByteSpan;

    let mut open = ByteRange::new(50, 149);
    open.last = None;
    assert!(ByteSpan::try_from(open).is_err());
}

#[cfg(feature = "hls")]
#[test]
fn an_hls_byte_range_and_a_byte_span_round_trip() {
    use broadcast_hls::ByteRange;
    use broadcast_net::range::ByteSpan;

    let range = ByteRange {
        length: 100,
        offset: Some(50),
    };
    let span = ByteSpan::try_from(range).expect("non-zero length");
    assert_eq!(span.offset, 50);
    assert_eq!(span.len.get(), 100);
    assert_eq!(ByteRange::from(span), range);
}

#[cfg(feature = "hls")]
#[test]
fn a_zero_length_hls_range_names_no_span() {
    use broadcast_hls::ByteRange;
    use broadcast_net::range::ByteSpan;

    let empty = ByteRange {
        length: 0,
        offset: Some(0),
    };
    assert!(ByteSpan::try_from(empty).is_err());
}
