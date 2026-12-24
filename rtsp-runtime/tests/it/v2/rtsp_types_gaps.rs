//! Why `v2` has header types of its own: for every row marked wrong in section 4 of
//! `docs/rtsp-runtime/RTSP2-DESIGN.md`, a value `rtsp-types` 0.2.0 mishandles and `v2` does not.
//! Both halves are asserted, so a fix there is noticed here.

use rtsp_runtime::v2::{
    HeaderFault, HeaderName, OfferEntry, Reading, RtpInfo, SmpteRate, TransportOffer,
};
use rtsp_types::headers::{self as theirs, TypedHeader};

use super::typed::{Side, limits, read};

fn response(name: &str, value: &str) -> rtsp_types::Response<Vec<u8>> {
    let wire = format!("RTSP/2.0 200 OK\r\nCSeq: 1\r\n{name}: {value}\r\n\r\n");
    match rtsp_types::Message::parse(wire.as_bytes()) {
        Ok((rtsp_types::Message::Response(response), _)) => response,
        other => panic!("{other:?}"),
    }
}

/// What `rtsp-types` makes of a header; `None` when it refuses it.
fn theirs<H: TypedHeader>(name: &str, value: &str) -> Option<H> {
    response(name, value)
        .typed_header::<H>()
        .ok()
        .map(|header| header.expect("the header is present"))
}

/// The canonical text `v2` gives a value that strict reading accepts.
fn ours(header: HeaderName, value: &str) -> String {
    let (value, reports) = read(header, Side::Response, value, Reading::Strict).unwrap();
    assert_eq!(reports, []);
    value.to_string()
}

fn our_fault(header: HeaderName, value: &str) -> HeaderFault {
    read(header, Side::Response, value, Reading::BestEffort).unwrap_err()
}

#[test]
fn literals_have_no_case() {
    let range = theirs::<theirs::Range>("Range", "NPT=10-20").unwrap();
    assert!(matches!(range, theirs::Range::Other(_)), "{range:?}");
    assert_eq!(ours(HeaderName::Range, "NPT=10-20"), "npt=10-20");

    let style = theirs::<theirs::SeekStyle>("Seek-Style", "rap").unwrap();
    assert_ne!(style, theirs::SeekStyle::Rap);
    assert_eq!(ours(HeaderName::SeekStyle, "rap"), "RAP");

    let transport = "rtp/avp/tcp;UNICAST;Interleaved=0-1";
    let parsed = theirs::<theirs::Transports>("Transport", transport).unwrap();
    assert!(matches!(parsed[0], theirs::Transport::Other(_)));
    assert_eq!(
        ours(HeaderName::Transport, transport),
        "RTP/AVP/TCP;unicast;interleaved=0-1"
    );

    let properties = theirs::<theirs::MediaProperties>("Media-Properties", "IMMUTABLE").unwrap();
    assert_ne!(properties[0], theirs::MediaProperty::Immutable);
    assert_eq!(ours(HeaderName::MediaProperties, "IMMUTABLE"), "Immutable");
}

#[test]
fn transport_reads_several_ssrcs() {
    let value = "RTP/AVP/UDP;unicast;ssrc=4D12AB92/0DF876A3";
    assert_eq!(theirs::<theirs::Transports>("Transport", value), None);
    assert_eq!(ours(HeaderName::Transport, value), value);
}

#[test]
fn one_broken_transport_does_not_lose_the_others() {
    let value = "RTP/AVP/UDP;unicast;ttl=many, RTP/AVP/TCP;unicast;interleaved=0-1";
    assert_eq!(theirs::<theirs::Transports>("Transport", value), None);

    let offer = TransportOffer::parse(value, &limits(), Reading::BestEffort).unwrap();
    let [OfferEntry::Ignored(ignored), OfferEntry::Understood(kept)] = offer.value().entries()
    else {
        panic!("{offer:?}");
    };
    assert_eq!(ignored.reason(), &HeaderFault::Syntax("ttl"));
    assert_eq!(kept.to_string(), "RTP/AVP/TCP;unicast;interleaved=0-1");
}

#[test]
fn transport_addresses_are_checked() {
    let value = r#"RTP/AVP/UDP;unicast;dest_addr="not an address""#;
    let parsed = theirs::<theirs::Transports>("Transport", value).unwrap();
    let theirs::Transport::Rtp(parsed) = &parsed[0] else {
        panic!("{parsed:?}");
    };
    assert_eq!(parsed.params.dest_addr, ["not an address"]);

    let ours = read(
        HeaderName::Transport,
        Side::Response,
        value,
        Reading::Strict,
    );
    assert_eq!(ours, Err(HeaderFault::NotUnderstood("address format")));
}

#[test]
fn range_allows_white_space_around_the_equals_sign() {
    for value in ["npt = 10-20", "npt= 10-20", "npt =10-20"] {
        let parsed = theirs::<theirs::Range>("Range", value);
        assert!(
            !matches!(parsed, Some(theirs::Range::Npt(_))),
            "{value}: {parsed:?}"
        );
        assert_eq!(ours(HeaderName::Range, value), "npt=10-20", "{value}");
    }
}

#[test]
fn range_refuses_a_fourth_time_field() {
    let value = "npt=1:2:3:4-";
    let parsed = theirs::<theirs::Range>("Range", value);
    assert!(matches!(parsed, Some(theirs::Range::Npt(_))), "{parsed:?}");
    assert_eq!(
        our_fault(HeaderName::Range, value),
        HeaderFault::Syntax("npt-time")
    );
}

#[test]
fn smpte_without_a_type_is_drop_frame() {
    // `rtsp-types` only documents the opposite, so there is no behaviour of its own to assert.
    let parsed = theirs::<theirs::Range>("Range", "smpte=0:10:00-").unwrap();
    assert!(matches!(parsed, theirs::Range::Smpte(_)));
    assert!(SmpteRate::Unnamed.is_drop_frame());
    assert!(!SmpteRate::Fps25.is_drop_frame());
}

#[test]
fn the_empty_query_form_is_read_and_written() {
    assert!(theirs::<theirs::MediaProperties>("Media-Properties", "").is_none());
    assert_eq!(theirs::<theirs::RtpInfos>("RTP-Info", ""), None);
    let empty =
        rtsp_types::Request::builder(rtsp_types::Method::GetParameter, rtsp_types::Version::V2_0)
            .typed_header(&theirs::MediaRange::from(Vec::new()))
            .empty();
    assert_eq!(
        empty.header(&theirs::MEDIA_RANGE),
        None,
        "the query is lost"
    );
    for header in [
        HeaderName::MediaProperties,
        HeaderName::RtpInfo,
        HeaderName::MediaRange,
    ] {
        assert_eq!(ours(header, ""), "", "{header}");
    }
}

#[test]
fn media_properties_numbers_are_plain_decimals() {
    for number in ["inf", "NaN", "1e3"] {
        let value = format!("Random-Access={number}");
        let parsed = theirs::<theirs::MediaProperties>("Media-Properties", &value);
        assert!(
            matches!(
                parsed.as_ref().map(|p| &p[0]),
                Some(theirs::MediaProperty::RandomAccess(Some(_)))
            ),
            "{number}: {parsed:?}"
        );
        assert_eq!(
            our_fault(HeaderName::MediaProperties, &value),
            HeaderFault::Syntax("Random-Access"),
            "{number}"
        );
    }
}

#[test]
fn rtp_info_takes_a_relative_url() {
    let value = r#"url="trackID=1" ssrc=0D12F123:seq=1;rtptime=2"#;
    assert_eq!(theirs::<theirs::RtpInfos>("RTP-Info", value), None);
    assert_eq!(ours(HeaderName::RtpInfo, value), value);
    let base = "rtsp://example.com/base/".parse().unwrap();
    let info = RtpInfo::parse(value, &limits(), Reading::Strict).unwrap();
    let url = info.value().streams()[0].resolve(&base).unwrap();
    assert_eq!(url.as_str(), "rtsp://example.com/base/trackID=1");
}

#[test]
fn session_timeout_survives_case_and_white_space() {
    for value in ["12345678;Timeout=90", "12345678;timeout = 90"] {
        let parsed = theirs::<theirs::Session>("Session", value);
        assert_eq!(parsed.and_then(|s| s.1), None, "{value}");
        assert_eq!(ours(HeaderName::Session, value), "12345678;timeout=90");
    }
}

#[test]
fn white_space_before_the_colon_is_refused_by_the_codec() {
    // Legal by HCOLON (RFC 7826 §20.1). The framer in front of the codec owns this one; no header
    // value is involved.
    let wire = b"RTSP/2.0 200 OK\r\nCSeq : 1\r\n\r\n";
    assert!(rtsp_types::Message::<Vec<u8>>::parse(wire).is_err());
}

#[test]
fn the_codec_joins_repeated_header_lines_as_we_do() {
    let lines = ["RTP/AVP;multicast", "RTP/AVP;unicast"];
    let wire = format!(
        "RTSP/2.0 200 OK\r\nCSeq: 1\r\nTransport: {}\r\nTransport: {}\r\n\r\n",
        lines[0], lines[1]
    );
    let (message, _) = rtsp_types::Message::<Vec<u8>>::parse(wire.as_bytes()).unwrap();
    let rtsp_types::Message::Response(message) = message else {
        panic!("a response");
    };
    let joined = message.header(&theirs::TRANSPORT).unwrap();
    let ours = HeaderName::Transport.join_lines(lines).unwrap();
    assert_eq!(joined.as_str().as_bytes(), ours);
}
