//! Input made to hurt: no panic, no superlinear time, no unbounded output, and no typed value that
//! writes a line break.

use std::time::{Duration, Instant};

use broadcast_core::Profile;
use broadcast_core::damage::{Damage, DamageKind, Severity};
use rtsp_runtime::StatusCode;
use rtsp_runtime::v2::{
    AcceptRanges, Address, AddressPair, CSeq, Connection, ConnectionOption, ContentModification,
    Date, Decimal, DeltaSeconds, ExtensionRange, FeatureTag, HeaderFault, HeaderLimits, HeaderName,
    Host, InterleavedChannels, Interval, MediaProperties, MediaProperty, MediaRange, NotifyReason,
    NptTime, Parameter, PipelineId, PropertyExtension, RangeFormat, Reading, RequestStatus,
    RtpInfo, RtpProfile, SeekStyle, Session, SessionToken, SmpteRange, SmpteRate, SmpteTime,
    SsrcInfo, StreamInfo, Supported, TerminateCause, TerminateReason, Timestamp, TransportAnswer,
    TransportOffer, TransportSpec, UtcTime,
};

use super::typed::{Side, all_kinds, read};

const UNITS: &[&str] = &[
    ",",
    ";",
    "\"",
    "\\",
    "\\\"",
    "\"\\",
    "=",
    "/",
    ":",
    "-",
    ".",
    " ",
    "\r\n ",
    "0",
    "9",
    "a",
    "é",
    "%",
    "%41",
    "[",
    "(",
    "a,",
    "a;",
    "a=b,",
    "a=\"b\",",
    "a=\"b\";",
    "npt=1-2,",
    "npt,",
    "\"\",",
    "\"1,",
    "ssrc=00000001:",
    "ssrc=00000001:seq=1 ",
    "seq=1;",
    "RTP/AVP;unicast,",
    "RTP/AVP;",
    "unicast;",
    "\":1\"/",
    "00000001/",
    "1:2,",
];
const PREFIXES: &[&str] = &[
    "",
    "RTP/AVP;unicast;",
    "RTP/AVP;unicast;dest_addr=",
    "RTP/AVP;unicast;ssrc=",
    "RTP/AVP;unicast;mode=\"",
    "RTP/SAVP;MIKEY=",
    "npt=",
    "smpte=",
    "clock=",
    "bytes=",
    "Scales=\"",
    "x=\"",
    "x=",
    "url=\"",
    "url=\"rtsp://h/a\" ",
    "url=\"rtsp://h/a\" ssrc=00000001:",
    "a;",
    "abc;",
    "a;user-msg=\"",
    "cseq=1 status=200 reason=\"",
    "Fri, 20 Dec 2013 10:20:32 +0000 (",
    "1 ",
    "1.",
];
const SUFFIXES: &[&str] = &["", "\"", "\";x", ")"];

/// Best-effort reading of `prefix`, `bytes` of `unit`, `suffix`: its time, text and reports.
fn read_repeated(
    (header, side): (HeaderName, Side),
    (prefix, unit, suffix): (&str, &str, &str),
    bytes: usize,
) -> Duration {
    let value = format!("{prefix}{}{suffix}", unit.repeat(bytes / unit.len()));
    let limits = HeaderLimits::for_profile(Profile::Headend)
        .with_max_value_bytes(value.len())
        .with_max_list_items(value.len() + 1)
        .with_max_parameters(value.len() + 1);
    let started = Instant::now();
    let (text, reports) = super::typed::read_limited(header, side, value.as_bytes(), &limits)
        .map_or((String::new(), 0), |(v, r)| (v.to_string(), r.len()));
    let elapsed = started.elapsed();
    let name = format!("{header}: {prefix:?} and {unit:?} repeated");
    assert!(reports <= value.len() + 1, "{name}: {reports} reports");
    let per_byte = 64;
    assert!(text.len() <= per_byte * (value.len() + 1), "{name}");
    elapsed
}

fn repetitions() -> impl Iterator<
    Item = (
        (HeaderName, Side),
        (&'static str, &'static str, &'static str),
    ),
> {
    all_kinds().flat_map(|kind| {
        UNITS.iter().flat_map(move |unit| {
            let ends = PREFIXES.iter().zip(SUFFIXES.iter().cycle());
            ends.map(move |(prefix, suffix)| (kind, (*prefix, *unit, *suffix)))
        })
    })
}

#[test]
fn any_repetition_is_read_in_linear_time_with_bounded_output() {
    const SMALL: usize = 2 << 10;
    const LARGE: usize = 512 << 10;
    const SLOWEST: usize = 24;
    // Linear reading takes a quarter of a second unoptimised; quadratic takes many minutes.
    const DEADLINE: Duration = Duration::from_secs(30);
    let mut timed: Vec<_> = repetitions()
        .map(|(kind, parts)| (read_repeated(kind, parts, SMALL), kind, parts))
        .collect();
    timed.sort_by_key(|(elapsed, ..)| core::cmp::Reverse(*elapsed));
    for (_, kind, parts) in &timed[..SLOWEST] {
        let elapsed = read_repeated(*kind, *parts, LARGE);
        assert!(elapsed < DEADLINE, "{kind:?} {parts:?}: {elapsed:?}");
    }
}

#[test]
fn the_limits_bind_in_both_modes_and_are_exact() {
    let limits = HeaderLimits::for_profile(Profile::Embedded)
        .with_max_value_bytes(40)
        .with_max_list_items(3)
        .with_max_parameters(2);
    let what = |fault| match fault {
        HeaderFault::Limit(limit) => limit.what,
        other => panic!("{other:?}"),
    };
    for reading in [Reading::Strict, Reading::BestEffort] {
        let tags =
            |text: &str| Supported::parse(text, &limits, reading).map_err(|e| e.fault().clone());
        assert_eq!(tags("a,b,c").unwrap().value().tags().len(), 3);
        assert_eq!(what(tags("a,b,c,d").unwrap_err()), "list elements");
        assert_eq!(what(tags("a,,,").unwrap_err()), "list elements");
        assert!(tags(&"a".repeat(40)).is_ok());
        assert_eq!(
            what(tags(&"a".repeat(41)).unwrap_err()),
            "header value bytes"
        );
        assert_eq!(
            what(tags(&" ".repeat(41)).unwrap_err()),
            "header value bytes"
        );

        let offer = |text: &str| TransportOffer::parse(text, &limits, reading).map(|_| ());
        assert_eq!(offer("RTP/AVP;unicast"), Ok(()));
        let over = offer("RTP/AVP;unicast;RTCP-mux").unwrap_err();
        assert_eq!(over.header(), HeaderName::Transport);
        assert_eq!(what(over.fault().clone()), "parameters");

        let rtp_info =
            |text: &str| RtpInfo::parse(text, &limits, reading).map_err(|e| e.fault().clone());
        assert!(rtp_info("url=\"/\" ssrc=00000001:a;b").is_ok());
        assert_eq!(
            what(rtp_info("url=\"/\" ssrc=00000001:a;b;c").unwrap_err()),
            "parameters"
        );
        let ranges = MediaRange::parse("npt,npt,npt,npt", &limits, reading);
        assert_eq!(what(ranges.unwrap_err().fault().clone()), "list elements");
    }
    let full = HeaderLimits::for_profile(Profile::Embedded);
    let ssrcs = |n: usize| {
        let ssrcs = "00000001/".repeat(n - 1) + "00000001";
        let value = format!("RTP/AVP;unicast;ssrc={ssrcs}");
        TransportAnswer::parse(value, &full, Reading::BestEffort).map(|_| ())
    };
    assert_eq!(ssrcs(32), Ok(()));
    assert_eq!(what(ssrcs(33).unwrap_err().fault().clone()), "parameters");
}

#[test]
fn the_presets() {
    let row = |profile| {
        let limits = HeaderLimits::for_profile(profile);
        (
            limits.max_value_bytes,
            limits.max_list_items,
            limits.max_parameters,
        )
    };
    assert_eq!(row(Profile::Embedded), (65_536, 32, 32));
    assert_eq!(row(Profile::Device), (65_536, 64, 32));
    assert_eq!(row(Profile::Server), (65_536, 256, 32));
    assert_eq!(row(Profile::Headend), (65_536, 1024, 32));
}

#[test]
fn bytes_that_are_not_utf8_are_refused() {
    for (header, side) in all_kinds() {
        for bad in [
            &b"\xff"[..],
            b"a\xc3",
            b"npt=1-\xc3\x28",
            b"\"\xed\xa0\x80\"",
        ] {
            for reading in [Reading::Strict, Reading::BestEffort] {
                let read = read(header, side, bad, reading);
                assert_eq!(read, Err(HeaderFault::NotUtf8), "{header}");
            }
        }
    }
}

#[test]
fn no_constructor_takes_a_line_break() {
    let url = |text: &str| text.parse::<url::Url>().unwrap();
    let status = || (CSeq::new(1).unwrap(), StatusCode::Ok);
    for control in ["\r\nSession: x", "\r", "\n", "\0", "\x7f", "\t", "\x1b"] {
        let evil = format!("a{control}b");
        let evil = evil.as_str();
        let refused = [
            ("AcceptRanges", RangeFormat::try_from(evil).is_err()),
            (
                "ConnectionOption",
                ConnectionOption::try_from(evil).is_err(),
            ),
            ("FeatureTag", FeatureTag::try_from(evil).is_err()),
            ("NotifyReason", NotifyReason::try_from(evil).is_err()),
            ("SeekStyle", SeekStyle::try_from(evil).is_err()),
            ("TerminateCause", TerminateCause::try_from(evil).is_err()),
            ("SessionToken", SessionToken::try_from(evil).is_err()),
            ("Host", Host::try_from(evil).is_err()),
            ("Timestamp", Timestamp::new(evil).is_err()),
            (
                "ExtensionRange format",
                ExtensionRange::new(evil, None).is_err(),
            ),
            (
                "ExtensionRange value",
                ExtensionRange::new("x", Some(evil)).is_err(),
            ),
            (
                "ExtensionRange quoted value",
                ExtensionRange::new("x", Some(&format!("\"{evil}\""))).is_err(),
            ),
            ("Parameter name", Parameter::flag(evil).is_err()),
            ("Parameter value", Parameter::new("x", evil).is_err()),
            (
                "PropertyExtension name",
                PropertyExtension::new(evil, None).is_err(),
            ),
            (
                "PropertyExtension value",
                PropertyExtension::new("x", Some(evil.to_owned())).is_err(),
            ),
            (
                "RequestStatus",
                RequestStatus::new(status().0, status().1, evil).is_err(),
            ),
            (
                "TerminateReason",
                TerminateReason::new(TerminateCause::ServerAdmin)
                    .with_user_message(evil)
                    .is_err(),
            ),
        ];
        for (name, refused) in refused {
            assert!(refused, "{name} took {control:?}");
        }
    }
    // `Url` removes or escapes line breaks itself; what it leaves in must still be a URI.
    let evil = url("rtsp://h/a\r\nb c\"d?e\"f");
    let stream = StreamInfo::new(&evil, SsrcInfo::from_seq(1, 1)).unwrap();
    assert!(!stream.to_string().contains(['\r', '\n']));
    for bad in [
        "rtsp://h/a|b",
        "rtsp://h/a\\b",
        "rtsp://h/a#b",
        "mailto:a@b",
        "rtsp:a",
    ] {
        let stream = StreamInfo::new(&url(bad), SsrcInfo::from_seq(1, 1));
        assert_eq!(stream, Err(HeaderFault::Syntax("url")), "{bad}");
    }
}

#[test]
fn names_with_a_meaning_cannot_be_extensions() {
    let parameter = |name: &str| Parameter::flag(name).unwrap();
    let reason = TerminateReason::new(TerminateCause::ServerAdmin);
    for name in ["TIME", "user-msg"] {
        let added = reason.clone().with_extension(parameter(name));
        assert_eq!(added, Err(HeaderFault::Conflict("generic-param")));
    }
    for name in ["Seq", "rtptime"] {
        let added = SsrcInfo::from_seq(1, 1).with_extension(parameter(name));
        assert_eq!(added, Err(HeaderFault::Conflict("generic-param")));
    }
    let property = PropertyExtension::new("scales", None);
    assert_eq!(property, Err(HeaderFault::Conflict("media-prop-ext")));
    let range = ExtensionRange::new("NPT", None);
    assert_eq!(range, Err(HeaderFault::Conflict("extension-format")));
}

#[test]
fn the_empty_lists_the_grammar_forbids_cannot_be_built() {
    assert_eq!(AcceptRanges::new([]), Err(HeaderFault::Empty));
    assert_eq!(Connection::new([]), Err(HeaderFault::Empty));
    assert_eq!(TransportOffer::new([]), Err(HeaderFault::Empty));
    assert!(Connection::close().closes());
}

#[test]
fn a_report_and_an_error_become_damage() {
    let limits = HeaderLimits::for_profile(Profile::Device).with_max_value_bytes(20);
    let parsed = Session::parse("abc;timeout=0", &limits, Reading::BestEffort).unwrap();
    let damage = Damage::from(parsed.reports()[0].clone());
    assert_eq!(damage.what(), "Session");
    assert_eq!(damage.kind(), DamageKind::MetadataSkipped);
    assert_eq!(damage.severity(), Severity::Degraded);
    assert!(damage.cause().is_some());

    let error = Session::parse("a b", &limits, Reading::Strict).unwrap_err();
    assert_eq!(error.header(), HeaderName::Session);
    assert_eq!(
        error.to_string(),
        "invalid Session header: session-id: not the RFC 7826 syntax"
    );
    assert_eq!(Damage::from(error.clone()).what(), "Session");
    let error = Session::parse("a".repeat(21), &limits, Reading::BestEffort).unwrap_err();
    assert_eq!(Damage::from(error).kind(), DamageKind::LimitReached);

    let ignored = TransportOffer::parse(
        "RTP/AVP;unicast;ssrc=00000001",
        &HeaderLimits::for_profile(Profile::Device),
        Reading::Strict,
    );
    let ignored = ignored.unwrap();
    let damage = Damage::from(ignored.reports()[0].clone());
    assert_eq!(
        damage.location().ordinal(),
        Some(0),
        "the element of the list"
    );
    assert_eq!(ignored.reports()[0].severity(), Severity::Informational);
}

#[test]
fn a_new_session_id_has_128_random_bits() {
    let ids: Vec<_> = (0..64).map(|_| SessionToken::random().unwrap()).collect();
    for id in &ids {
        assert_eq!(id.as_str().len(), 32);
        assert!(id.as_str().bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(ids.iter().filter(|other| *other == id).count(), 1);
        let header = Session::new(id.clone()).to_string();
        assert!(read(HeaderName::Session, Side::Response, header, Reading::Strict).is_ok());
    }
    for position in 0..32 {
        let digits: std::collections::BTreeSet<_> = ids
            .iter()
            .map(|id| id.as_str().as_bytes()[position])
            .collect();
        assert!(digits.len() > 4, "digit {position} varies: {digits:?}");
    }
}

#[test]
fn constructors_check_their_ranges_and_their_combinations() {
    let out = |what| Some(HeaderFault::OutOfRange(what));
    let conflict = |what| Some(HeaderFault::Conflict(what));

    assert_eq!(CSeq::new(999_999_999).err(), None);
    assert_eq!(CSeq::new(1_000_000_000).err(), out("cseq-nr"));
    assert_eq!(PipelineId::new(99_999_999).err(), None);
    assert_eq!(PipelineId::new(100_000_000).err(), out("startup-id"));
    assert_eq!(Decimal::new(999_999_999_999, 999_999_999).err(), None);
    assert_eq!(
        Decimal::new(1_000_000_000_000, 0).err(),
        out("decimal number")
    );
    assert_eq!(Decimal::new(0, 1_000_000_000).err(), out("decimal number"));
    assert_eq!(Decimal::ZERO.as_seconds(), Duration::ZERO);
    let seconds = Duration::new(7, 5);
    assert_eq!(Decimal::try_from(seconds).unwrap().as_seconds(), seconds);
    assert_eq!(DeltaSeconds::new(9_999_999_999_999_999_999).err(), None);
    assert_eq!(
        DeltaSeconds::new(10_000_000_000_000_000_000).err(),
        out("delta-seconds")
    );
    let long = Duration::from_secs(9_999_999_999_999_999_999);
    assert_eq!(NptTime::at(long).err(), None);
    assert_eq!(
        NptTime::at(long + Duration::from_secs(1)).err(),
        out("npt-time")
    );

    assert_eq!(SmpteTime::new(99, 59, 59).err(), None);
    for (h, m, s) in [(100, 0, 0), (0, 60, 0), (0, 0, 60)] {
        assert_eq!(SmpteTime::new(h, m, s).err(), out("smpte-time"));
    }
    let midnight = SmpteTime::new(0, 0, 0).unwrap();
    assert_eq!(midnight.with_frames(0, 100).err(), out("smpte-time"));
    let frame_29 = midnight.with_frames(29, 99).unwrap();
    assert_eq!(
        SmpteRange::new(SmpteRate::Drop30, Interval::Until(frame_29)).err(),
        None
    );
    let at_25 = SmpteRange::new(SmpteRate::Fps25, Interval::Until(frame_29));
    assert_eq!(at_25.err(), out("smpte-time"));

    let year = |text: &str| text.parse::<jiff::Timestamp>().unwrap();
    assert_eq!(UtcTime::new(year("0000-01-01T00:00:00Z")).err(), None);
    assert_eq!(
        UtcTime::new(year("-000001-12-31T23:59:59Z")).err(),
        out("utc-time")
    );
    assert_eq!(
        Date::new(year("-000001-12-31T23:59:59Z")).err(),
        out("date-time")
    );
    for (at, whole) in [
        ("1969-12-31T23:59:58.5Z", "Wed, 31 Dec 1969 23:59:58 +0000"),
        (
            "2013-12-20T10:20:32.999999999Z",
            "Fri, 20 Dec 2013 10:20:32 +0000",
        ),
    ] {
        assert_eq!(Date::new(year(at)).unwrap().to_string(), whole);
    }

    let timestamp = |value: &str| Timestamp::new(value).unwrap();
    let most = Duration::new(999_999_999, 999_999_999);
    assert_eq!(timestamp("1").with_delay(most).err(), None);
    let over = most + Duration::from_nanos(1);
    assert_eq!(timestamp("1").with_delay(over).err(), out("delay"));
    assert_eq!(timestamp("").with_delay(most).err(), conflict("delay"));

    let session = Session::new(SessionToken::try_from("abc").unwrap());
    let zero = DeltaSeconds::new(0).unwrap();
    assert_eq!(session.with_timeout(zero).err(), out("timeout"));

    let channels = InterleavedChannels::new(0, 1).unwrap();
    let interleaved = TransportSpec::interleaved(RtpProfile::Avp, channels);
    let ports = AddressPair::single(Address::port_only(1));
    assert_eq!(interleaved.with_src(ports).err(), conflict("src_addr"));
    let unicast = || TransportSpec::unicast(RtpProfile::Avp, None);
    let host = Host::try_from("192.0.2.1").unwrap();
    let offered = AddressPair::new(
        Address::port_only(8),
        Address::new(Host::V6([1; 16].into()), 9),
    );
    let completed = unicast()
        .with_dest(offered.with_default_host(&host))
        .unwrap();
    assert_eq!(
        completed.to_string(),
        "RTP/AVP/UDP;unicast;dest_addr=\"192.0.2.1:8\"/\"[101:101:101:101:101:101:101:101]:9\""
    );
    let interleaved = TransportSpec::interleaved(RtpProfile::Avp, channels);
    let ports = AddressPair::single(Address::port_only(1));
    assert_eq!(interleaved.with_dest(ports).err(), conflict("dest_addr"));
    assert_eq!(unicast().with_ttl(1).err(), conflict("ttl"));
    let two = core::num::NonZeroU32::new(2).unwrap();
    assert_eq!(unicast().with_layers(two).err(), conflict("layers"));
    let offered = TransportOffer::new([unicast().with_ssrc([1])]);
    assert_eq!(offered.err(), conflict("ssrc"));

    let spans = MediaProperties::query().with(MediaProperty::Scales(Vec::new()));
    assert_eq!(spans.err(), Some(HeaderFault::Empty));
    let twice = MediaProperty::Content(ContentModification::Dynamic);
    let properties = MediaProperties::query().with(twice.clone()).unwrap();
    let again = properties.with(twice).err();
    assert_eq!(again, Some(HeaderFault::Duplicate("content modification")));
}
