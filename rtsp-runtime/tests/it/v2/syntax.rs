//! The grammar of RFC 7826 §20 per header: case, white space, folding, quoted-strings and the
//! edges of every number.

use rtsp_runtime::v2::{
    Date,
    HeaderFault::{
        self, Conflict, ControlCharacter, Duplicate, Empty, EmptyElement, Missing, NotUnderstood,
        OutOfRange, Syntax, UnterminatedQuote,
    },
    HeaderName, MediaProperties, OfferEntry, Reading, Retention, RtpInfo, Session, TransportOffer,
};

use super::typed::{Side, all_kinds, limits, read};

use HeaderName as H;
use Side::{Request, Response};

/// Every spelling is accepted by strict reading, without a report, and written as `canonical`.
fn same(header: H, side: Side, canonical: &str, spellings: &[&str]) {
    for spelling in spellings.iter().chain([&canonical]) {
        let (value, reports) = read(header, side, spelling, Reading::Strict)
            .unwrap_or_else(|fault| panic!("{header}: {spelling:?}: {fault}"));
        assert_eq!(value.to_string(), canonical, "{header}: {spelling:?}");
        assert_eq!(reports, [], "{header}: {spelling:?}");
    }
}

/// Strict reading refuses the value with `fault`; best effort does too.
fn refused(header: H, side: Side, fault: HeaderFault, values: &[&str]) {
    for value in values {
        for reading in [Reading::Strict, Reading::BestEffort] {
            let read = read(header, side, value, reading);
            assert_eq!(read, Err(fault.clone()), "{header}: {value:?}, {reading}");
        }
    }
}

/// Strict reading refuses the value; best effort reports the same fault and keeps `kept`.
fn repaired(header: H, side: Side, value: &str, fault: HeaderFault, kept: &str) {
    let strict = read(header, side, value, Reading::Strict);
    assert_eq!(strict, Err(fault.clone()), "{header}: {value:?}");
    let (read, reports) = read(header, side, value, Reading::BestEffort).unwrap();
    assert_eq!(read.to_string(), kept, "{header}: {value:?}");
    assert_eq!(reports, std::slice::from_ref(&fault), "{header}: {value:?}");
}

/// A legal part that cannot be used: both modes report it and keep `kept`.
fn set_aside(header: H, side: Side, value: &str, fault: HeaderFault, kept: &str) {
    for reading in [Reading::Strict, Reading::BestEffort] {
        let (read, reports) = read(header, side, value, reading)
            .unwrap_or_else(|fault| panic!("{header}: {value:?}, {reading}: {fault}"));
        assert_eq!(read.to_string(), kept, "{header}: {value:?}, {reading}");
        assert_eq!(
            reports,
            std::slice::from_ref(&fault),
            "{header}: {value:?}, {reading}"
        );
    }
}

#[test]
fn every_header_takes_folds_and_tabs_and_refuses_other_line_breaks() {
    let examples = [
        (H::AcceptRanges, Request, "npt,@smpte", "npt, smpte"),
        (H::Connection, Request, "close@", "close"),
        (H::CSeq, Request, "@7", "7"),
        (
            H::Date,
            Request,
            "Fri, 20 Dec 2013@10:20:32 +0000",
            "Fri, 20 Dec 2013 10:20:32 +0000",
        ),
        (H::IfMatch, Request, "\"a\",@W/\"b@c\"", "\"a\", W/\"b c\""),
        (
            H::IfModifiedSince,
            Request,
            "Sat, 29 Oct 1994@19:43:31 GMT",
            "Sat, 29 Oct 1994 19:43:31 +0000",
        ),
        (H::IfNoneMatch, Request, "@*", "*"),
        (
            H::LastModified,
            Request,
            "Sat, 29 Oct 1994 19:43:31@+0000",
            "Sat, 29 Oct 1994 19:43:31 +0000",
        ),
        (
            H::MediaProperties,
            Request,
            "Scales=\"1,@2\"",
            "Scales=\"1, 2\"",
        ),
        (H::MediaRange, Request, "npt=1-2,@clock", "npt=1-2, clock"),
        (H::MTag, Request, "W/\"a@b\"", "W/\"a b\""),
        (H::NotifyReason, Request, "@scale-change", "scale-change"),
        (H::PipelinedRequests, Request, "7@", "7"),
        (H::ProxySupported, Request, "a@,b", "a, b"),
        (H::Range, Request, "npt@=1-2", "npt=1-2"),
        (
            H::RequestStatus,
            Request,
            "cseq=1@status=200 reason=\"a@b\"",
            "cseq=1 status=200 reason=\"a b\"",
        ),
        (H::Require, Request, "a,@b", "a, b"),
        (H::RetryAfter, Request, "@120", "120"),
        (
            H::RtpInfo,
            Request,
            "url=\"rtsp://h/a\"@ssrc=00000001:@seq=1",
            "url=\"rtsp://h/a\" ssrc=00000001:seq=1",
        ),
        (H::Scale, Request, "@-2", "-2"),
        (H::SeekStyle, Request, "@Next", "Next"),
        (H::Session, Request, "abc;@timeout=5", "abc;timeout=5"),
        (H::Speed, Request, "1@-@2", "1-2"),
        (H::Supported, Request, "a,@b", "a, b"),
        (
            H::TerminateReason,
            Request,
            "Server-Admin@;user-msg=\"a@b\"",
            "Server-Admin;user-msg=\"a b\"",
        ),
        (H::Timestamp, Request, "12.5@0.25", "12.5 0.25"),
        (
            H::Transport,
            Request,
            "RTP/AVP/UDP;@multicast;ttl=1",
            "RTP/AVP/UDP;multicast;ttl=1",
        ),
        (
            H::Transport,
            Response,
            "RTP/AVP/UDP;@unicast",
            "RTP/AVP/UDP;unicast",
        ),
        (H::Unsupported, Request, "a,@b", "a, b"),
    ];
    let covered: Vec<_> = examples
        .iter()
        .map(|(header, side, ..)| (*header, *side))
        .collect();
    assert_eq!(covered, all_kinds().collect::<Vec<_>>());
    for (header, side, value, canonical) in examples {
        for space in [" ", "\t", "\r\n ", "\r\n\t"] {
            let value = value.replace('@', space);
            let (value, reports) = read(header, side, &value, Reading::Strict).unwrap();
            assert_eq!(value.to_string(), canonical, "{header} {space:?}");
            assert_eq!(reports, []);
        }
        for bad in ["\r\n", "\n", "\r", "\0", "\x7f", "\r\nX-Evil: 1", "\n "] {
            let value = value.replace('@', bad);
            let read = read(header, side, &value, Reading::BestEffort);
            assert_eq!(read, Err(ControlCharacter), "{header} {bad:?}");
        }
    }
}

#[test]
fn accept_ranges() {
    same(
        H::AcceptRanges,
        Request,
        "npt, smpte, smpte-30-drop, smpte-25, clock, x-frames",
        &["NPT,Smpte , SMPTE-30-Drop,smpte-25,CLOCK ,x-frames"],
    );
    refused(H::AcceptRanges, Request, Empty, &["", " "]);
    repaired(
        H::AcceptRanges,
        Request,
        "npt,,clock",
        EmptyElement,
        "npt, clock",
    );
    repaired(
        H::AcceptRanges,
        Request,
        "npt,a b",
        Syntax("range-unit"),
        "npt",
    );
    refused(
        H::AcceptRanges,
        Request,
        Syntax("range-unit"),
        &["a=b", "\"npt\""],
    );
    refused(H::AcceptRanges, Request, EmptyElement, &[","]);
}

#[test]
fn connection_and_feature_tags() {
    same(H::Connection, Request, "close, keep", &["CLOSE,keep"]);
    refused(H::Connection, Request, Empty, &[""]);
    refused(H::Connection, Request, Syntax("connection-token"), &["a/b"]);
    for header in [H::Supported, H::ProxySupported] {
        same(header, Request, "", &[" "]);
    }
    for header in [H::Require, H::Unsupported] {
        refused(header, Request, Empty, &[""]);
    }
    for header in [H::Supported, H::ProxySupported, H::Require, H::Unsupported] {
        same(
            header,
            Request,
            "play.basic, play.scale, play.speed, setup.rtp.rtcp.mux, com.example.x",
            &["play.basic,play.scale ,play.speed,setup.rtp.rtcp.mux,com.example.x"],
        );
        repaired(
            header,
            Request,
            "play.basic, a;b",
            Syntax("feature-tag"),
            "play.basic",
        );
    }
}

#[test]
fn feature_tags_have_case_because_they_are_not_literals_of_the_grammar() {
    use rtsp_runtime::v2::FeatureTag;
    assert_eq!(
        FeatureTag::try_from("play.basic"),
        Ok(FeatureTag::PlayBasic)
    );
    assert_ne!(
        FeatureTag::try_from("Play.Basic"),
        Ok(FeatureTag::PlayBasic)
    );
}

#[test]
fn numbers() {
    same(H::CSeq, Request, "999999999", &[" 999999999 "]);
    same(H::CSeq, Request, "0", &["000000000"]);
    refused(
        H::CSeq,
        Request,
        Syntax("cseq-nr"),
        &["", "1000000000", "-1", "+1", "1 2", "0x1", "١"],
    );
    same(H::PipelinedRequests, Request, "99999999", &[]);
    refused(
        H::PipelinedRequests,
        Request,
        Syntax("startup-id"),
        &["", "100000000", "a", "1;2"],
    );
}

#[test]
fn dates() {
    same(
        H::Date,
        Request,
        "Fri, 20 Dec 2013 10:20:32 +0000",
        &[
            "Fri, 20 Dec 2013 10:20:32 GMT",
            "fri, 20 dec 2013 10:20:32 -0000",
            "20 Dec 2013 12:20:32 +0200",
            "Fri, 20 Dec 2013 10:20:32 +0000 (a comment (nested))",
            "Fri, 20 Dec 2013 10:20:32 +0000 (a \\( b)",
            "Fri, (early) 20 Dec 2013 10:20:32 +0000",
        ],
    );
    same(
        H::Date,
        Request,
        "Thu, 05 Dec 2013 10:20:00 +0000",
        &["Thu, 5 Dec 2013 10:20 GMT"],
    );
    // The REDIRECT example of §13.10 gives a Tuesday as a Thursday.
    set_aside(
        H::Date,
        Request,
        "Thu, 13 Feb 1996 14:30:43 GMT",
        Conflict("day-name"),
        "Tue, 13 Feb 1996 14:30:43 +0000",
    );
    refused(
        H::Date,
        Request,
        Syntax("date-time"),
        &[
            "",
            "2013-12-20T10:20:32Z",
            "Fri, 32 Dec 2013 10:20:32 GMT",
            "Fri, 20 Dec 2013 10:20:32 +0000 (open",
            "120",
            "Fri, 20 Dec 2013",
        ],
    );
    same(
        H::RetryAfter,
        Response,
        "Fri, 31 Dec 1999 23:59:59 +0000",
        &["Fri, 31 Dec 1999 23:59:59 GMT"],
    );
    same(H::RetryAfter, Response, "9999999999999999999", &[]);
    refused(
        H::RetryAfter,
        Response,
        Syntax("date-time"),
        &["", "10000000000000000000", "-1", "1.5"],
    );
}

#[test]
fn npt_ranges() {
    same(
        H::Range,
        Request,
        "npt=0-634.1",
        &["npt=00:00:00-00:10:34.10", "NPT = 0:0:0-0:10:34.1"],
    );
    same(H::Range, Request, "npt=now-", &["npt=NOW-", "Npt=Now-"]);
    same(H::Range, Request, "npt=-145", &["npt=-0:2:25"]);
    same(H::Range, Request, "npt", &["NPT", " npt "]);
    same(
        H::Range,
        Request,
        "npt=9999999999999999999.999999999-0",
        &[],
    );
    same(H::Range, Request, "npt=1411206-", &["npt=392:00:06-"]);
    same(H::Range, Request, "npt=0.000000001-", &[]);
    refused(
        H::Range,
        Request,
        Syntax("npt-range-spec"),
        &["npt=", "npt=-", "npt=10", "npt=now"],
    );
    refused(
        H::Range,
        Request,
        Syntax("npt-time"),
        &[
            "npt=1:2:3:4-",
            "npt=1:2-",
            "npt=10 -20",
            "npt=1-2-3",
            "npt=1.-",
            "npt=.5-",
            "npt=1.0000000001-",
            "npt=10000000000000000000-",
            "npt=1:2:003-",
            "npt=1:002:3-",
            "npt=a-",
            "npt=\"1\"-",
            "npt=1:2:3.-",
            "npt=1-;time=5",
        ],
    );
    refused(
        H::Range,
        Request,
        OutOfRange("npt-time"),
        &[
            "npt=0:60:00-",
            "npt=0:00:60-",
            "npt=9999999999999999999:00:00-",
            "npt=2777777777777778:00:00-",
        ],
    );
    same(H::Range, Request, "npt=3599-", &["npt=0:59:59-"]);
    refused(
        H::Range,
        Request,
        Syntax("ranges-spec"),
        &["", "=1-2", "a b=1-2", "npt;x=1-"],
    );
}

#[test]
fn smpte_ranges() {
    same(
        H::Range,
        Request,
        "smpte=10:12:33:20-",
        &["SMPTE=10:12:33:20-"],
    );
    same(
        H::Range,
        Request,
        "smpte=10:07:00-10:07:33:05.01",
        &["smpte=10:7:0-10:7:33:5.1"],
    );
    same(
        H::Range,
        Request,
        "smpte-25=10:07:00:24-",
        &["Smpte-25=10:07:00:24.0-", "smpte-25=10:07:00:24.00-"],
    );
    same(
        H::Range,
        Request,
        "smpte-30-drop=-00:00:00:00.99",
        &["smpte-30-DROP=-0:0:0:0.99"],
    );
    same(
        H::Range,
        Request,
        "smpte=99:59:59:29.99-",
        &["smpte=99:59:59:29.99-"],
    );
    same(H::Range, Request, "smpte-25", &["SMPTE-25"]);
    refused(
        H::Range,
        Request,
        Syntax("smpte-time"),
        &[
            "smpte=1:2-",
            "smpte=1:2:3:4:5-",
            "smpte=1:2:3.4-",
            "smpte=100:0:0-",
            "smpte=1:2:3:4.-",
            "smpte=now-",
        ],
    );
    refused(
        H::Range,
        Request,
        OutOfRange("smpte-time"),
        &[
            "smpte=1:60:0-",
            "smpte=1:0:60-",
            "smpte=0:0:0:30-",
            "smpte-25=0:0:0:25-",
            "smpte-25=0:0:0-0:0:0:25",
        ],
    );
    refused(
        H::Range,
        Request,
        Syntax("smpte-range-spec"),
        &["smpte=1:2:3", "smpte=-"],
    );
}

#[test]
fn clock_and_extension_ranges() {
    same(
        H::Range,
        Request,
        "clock=19961108T143720.25Z-19961108T144725.25Z",
        &["CLOCK=19961108t143720.250z-19961108T144725.25Z"],
    );
    same(H::Range, Request, "clock=00000101T000000Z-", &[]);
    refused(
        H::Range,
        Request,
        Syntax("utc-time"),
        &[
            "clock=19961108T143720-",
            "clock=19961108T1437Z-",
            "clock=1996118T143720Z-",
            "clock=19961108143720Z-",
            "clock=19961108T143720.Z-",
            "clock=now-",
            "clock=19961108T143720.1234567891Z-",
            "clock=199611080T43720Z-",
        ],
    );
    refused(
        H::Range,
        Request,
        OutOfRange("utc-time"),
        &[
            "clock=19961308T143720Z-",
            "clock=19960230T143720Z-",
            "clock=19961108T243720Z-",
            "clock=19961108T146020Z-",
            "clock=19961108T143761Z-",
            "clock=19961108T143760Z-",
            "clock=20161231T225960Z-",
        ],
    );
    refused(
        H::Range,
        Request,
        Syntax("utc-range-spec"),
        &["clock=19961108T143720Z"],
    );
    same(H::Range, Request, "smpte-24=1:2:3-", &["smpte-24 = 1:2:3-"]);
    same(H::Range, Request, "bytes=\"a, \\\"b\"-5", &[]);
    same(H::Range, Request, "x-frames", &[]);
    refused(
        H::Range,
        Request,
        Syntax("range-value"),
        &["bytes=", "bytes=a b", "bytes=a;b", "bytes=\"a", "bytes=é"],
    );
}

#[test]
fn media_range() {
    same(
        H::MediaRange,
        Response,
        "npt=1-2, npt=5-9, clock",
        &["NPT=1-2,npt = 5-9 , Clock"],
    );
    same(H::MediaRange, Response, "", &[" "]);
    repaired(
        H::MediaRange,
        Response,
        "npt=1-2, npt=x-",
        Syntax("npt-time"),
        "npt=1-2",
    );
    refused(
        H::MediaRange,
        Response,
        Syntax("npt-time"),
        &["npt=x-", "npt=x-, npt=0:60:0-"],
    );
}

#[test]
fn media_properties() {
    same(
        H::MediaProperties,
        Response,
        "Random-Access=2.5, Immutable, Unlimited, Scales=\"-20, -10, 0.5:1.5, 4\"",
        &["scales = \"-20,-10 ,0.5 : 1.5,4.0\",UNLIMITED,random-access = 02.50 , immutable"],
    );
    same(
        H::MediaProperties,
        Response,
        "Random-Access",
        &["RANDOM-ACCESS"],
    );
    same(
        H::MediaProperties,
        Response,
        "Beginning-Only, Dynamic",
        &["dynamic,beginning-only"],
    );
    same(
        H::MediaProperties,
        Response,
        "No-Seeking, Time-Progressing, Time-Duration=0",
        &["No-Seeking, Time-Progressing, Time-Duration=0.0"],
    );
    same(
        H::MediaProperties,
        Response,
        "Time-Limited=20141224T150000Z, x-a, x-b=c, x-d=\"e, \\\"f\\\\\"",
        &["x-a, time-limited=20141224T150000Z, x-b=\"c\", x-d=\"e, \\\"f\\\\\""],
    );
    same(H::MediaProperties, Response, "x-a=\"\"", &[]);
    // The answer in §18.54 has a time without its `Z`.
    repaired(
        H::MediaProperties,
        Response,
        "Random-Access=0.6, Dynamic, Time-Limited=20081128T165900",
        Syntax("utc-time"),
        "Random-Access=0.6, Dynamic",
    );
    for (bad, fault) in [
        ("Random-Access=-1", Syntax("Random-Access")),
        ("Random-Access=\"1\"", Syntax("Random-Access")),
        ("Random-Access=1000000000000", Syntax("Random-Access")),
        ("Beginning-Only=1", Syntax("Beginning-Only")),
        ("Time-Limited", Syntax("Time-Limited")),
        ("Time-Duration", Syntax("Time-Duration")),
        ("Scales", Syntax("Scales")),
        ("Scales=1", Syntax("Scales")),
        ("Scales=\"1", UnterminatedQuote),
        ("Scales=\"0\"", OutOfRange("scale-value")),
        ("Scales=\"1:0\"", OutOfRange("scale-value")),
        ("Scales=\"1:2:3\"", Syntax("scale-value")),
        ("Scales=\"\"", Empty),
        ("x=a b", Syntax("media-prop-ext")),
        ("x=\"a\\b\"", Syntax("media-prop-ext")),
        ("x=", Syntax("media-prop-ext")),
        ("a b", Syntax("media-prop-value")),
    ] {
        refused(H::MediaProperties, Response, fault.clone(), &[bad]);
        let mixed = format!("Dynamic, {bad}");
        if matches!(fault, OutOfRange(_)) {
            set_aside(H::MediaProperties, Response, &mixed, fault, "Dynamic");
        } else {
            repaired(H::MediaProperties, Response, &mixed, fault, "Dynamic");
        }
    }
    set_aside(
        H::MediaProperties,
        Response,
        "Immutable, Dynamic",
        Duplicate("content modification"),
        "Immutable",
    );
    set_aside(
        H::MediaProperties,
        Response,
        "Unlimited, Time-Duration=1",
        Duplicate("retention"),
        "Unlimited",
    );
    set_aside(
        H::MediaProperties,
        Response,
        "No-Seeking, Random-Access",
        Duplicate("random access"),
        "No-Seeking",
    );
    set_aside(
        H::MediaProperties,
        Response,
        "Scales=\"1\", Scales=\"2\"",
        Duplicate("Scales"),
        "Scales=\"1\"",
    );
    set_aside(
        H::MediaProperties,
        Response,
        "Scales=\"1, 0, 2\"",
        OutOfRange("scale-value"),
        "Scales=\"1, 2\"",
    );
}

#[test]
fn scale_and_speed() {
    same(H::Scale, Request, "-3.5", &["-3.50", "-03.500000000"]);
    same(H::Scale, Request, "999999999999.999999999", &[]);
    refused(
        H::Scale,
        Request,
        Syntax("scale-value"),
        &[
            "",
            "+1",
            "--1",
            "- 1",
            "1.",
            ".5",
            "1e3",
            "inf",
            "1,2",
            "1000000000000",
        ],
    );
    refused(H::Scale, Request, OutOfRange("scale-value"), &["0", "-0.0"]);
    same(H::Speed, Request, "1-2.5", &["1.0-2.5", "1.0 - 2.5"]);
    same(H::Speed, Request, "2.5-2.5", &[]);
    refused(
        H::Speed,
        Request,
        Syntax("speed"),
        &["", "1", "1-2-3", "-1-2", "1-"],
    );
    refused(
        H::Speed,
        Request,
        OutOfRange("speed"),
        &["0-1", "2-1", "0-0"],
    );
}

#[test]
fn seek_style_and_notify_reason() {
    for (canonical, other) in [
        ("RAP", "rap"),
        ("CoRAP", "CORAP"),
        ("First-Prior", "first-prior"),
        ("Next", "NEXT"),
        ("x-y", " x-y "),
    ] {
        same(H::SeekStyle, Request, canonical, &[other]);
    }
    refused(
        H::SeekStyle,
        Request,
        Syntax("seek style"),
        &["", "RAP, Next", "\"RAP\""],
    );
    for (canonical, other) in [
        ("end-of-stream", "End-Of-Stream"),
        ("media-properties-update", "Media-Properties-Update"),
        ("scale-change", "SCALE-CHANGE"),
        ("x-y", " x-y "),
    ] {
        same(H::NotifyReason, Request, canonical, &[other]);
    }
    refused(
        H::NotifyReason,
        Request,
        Syntax("notify reason"),
        &["", "a b"],
    );
}

#[test]
fn request_status() {
    same(
        H::RequestStatus,
        Request,
        "cseq=63 status=500 reason=\"Media data unavailable\"",
        &["CSeq = 63   STATUS= 500 Reason =\"Media data unavailable\""],
    );
    // Reason-Phrase is not a quoted-string: it has no escapes, and may hold a bare quote.
    same(
        H::RequestStatus,
        Request,
        r#"cseq=1 status=299 reason="a "b" \c\""#,
        &[],
    );
    refused(
        H::RequestStatus,
        Request,
        Syntax("reason"),
        &[
            "cseq=1 status=200 reason=\"\"",
            "cseq=1 status=200 reason=OK",
            "cseq=1 status=200 reason=\"",
            "cseq=1 status=200 reason=\"OK\" x",
        ],
    );
    refused(
        H::RequestStatus,
        Request,
        Syntax("status"),
        &[
            "cseq=1 status=99 reason=\"a\"",
            "cseq=1 status=1000 reason=\"a\"",
            "cseq=1 status=ok reason=\"a\"",
        ],
    );
    refused(
        H::RequestStatus,
        Request,
        Syntax("cseq-nr"),
        &[
            "cseq=1;status=200 reason=\"a\"",
            "cseq=1000000000 status=200 reason=\"a\"",
        ],
    );
    refused(
        H::RequestStatus,
        Request,
        Missing("cseq"),
        &["", "status=200 cseq=1 reason=\"a\""],
    );
    refused(
        H::RequestStatus,
        Request,
        Missing("status"),
        &["cseq=1", "cseq=1 reason=\"a\""],
    );
    refused(
        H::RequestStatus,
        Request,
        Missing("reason"),
        &["cseq=1 status=200"],
    );
}

#[test]
fn rtp_info() {
    let canonical = concat!(
        r#"url="rtsp://example.com/foo/audio" ssrc=0A13C760:seq=45102;rtptime=12345678, "#,
        r#"url="rtsp://example.com/foo/video" ssrc=9A9DE123:seq=30211;rtptime=29567112"#,
    );
    same(
        H::RtpInfo,
        Response,
        canonical,
        &[concat!(
            r#"URL = "rtsp://example.com/foo/audio" SSRC = 0a13c760 : SEQ = 45102 ; RtpTime=12345678,"#,
            r#"url="rtsp://example.com/foo/video"  ssrc=9a9de123:seq=30211;rtptime=29567112"#,
        )],
    );
    same(
        H::RtpInfo,
        Response,
        r#"url="rtsp://h/a,b;c" ssrc=00000001:seq=65535 ssrc=00000002:rtptime=4294967295;x;y=z;w="a b""#,
        &[
            r#"url="rtsp://h/a,b;c" ssrc=00000001:seq=65535  ssrc=00000002:x;y="z";rtptime=4294967295;w="a b""#,
        ],
    );
    same(
        H::RtpInfo,
        Response,
        r#"url="" ssrc=00000001:seq=1"#,
        &[r#"url="" ssrc=00000001:seq=1"#],
    );
    same(
        H::RtpInfo,
        Response,
        r#"url="/x?y" ssrc=00000001:seq=1"#,
        &[r#"url="/x?y" ssrc=00000001:seq=1"#],
    );
    same(H::RtpInfo, Response, "", &[" "]);

    let part = |seq: &str| format!(r#"url="rtsp://h/a" ssrc=00000001:{seq};rtptime=5"#);
    let kept = r#"url="rtsp://h/a" ssrc=00000001:rtptime=5"#;
    for (seq, fault) in [
        ("seq=65536", OutOfRange("seq")),
        ("seq=000001", Syntax("seq")),
        ("seq=99999999999999999999999", Syntax("seq")),
        ("seq=x", Syntax("seq")),
        ("seq", Syntax("seq")),
        ("seq=", Syntax("seq")),
        ("", EmptyElement),
        ("a/b=1", Syntax("generic-param")),
        ("x=\"a\\b\"", Syntax("ri-parameter")),
    ] {
        if fault == Syntax("ri-parameter") {
            refused(H::RtpInfo, Response, fault, &[&part(seq)]);
        } else if matches!(fault, OutOfRange(_)) {
            set_aside(H::RtpInfo, Response, &part(seq), fault, kept);
        } else {
            repaired(H::RtpInfo, Response, &part(seq), fault, kept);
        }
    }
    set_aside(
        H::RtpInfo,
        Response,
        r#"url="rtsp://h/a" ssrc=00000001:rtptime=5;rtptime=6"#,
        Duplicate("rtptime"),
        kept,
    );
    set_aside(
        H::RtpInfo,
        Response,
        r#"url="rtsp://h/a" ssrc=00000001:rtptime=5;seq=1;seq=2"#,
        Duplicate("seq"),
        r#"url="rtsp://h/a" ssrc=00000001:seq=1;rtptime=5"#,
    );

    set_aside(
        H::RtpInfo,
        Response,
        r#"url="rtsp://h/a" ssrc=00000001:seq=1;rtptime=4294967296"#,
        OutOfRange("rtptime"),
        r#"url="rtsp://h/a" ssrc=00000001:seq=1"#,
    );
    // RTSP 1.0 has no SSRC and no quotes.
    refused(
        H::RtpInfo,
        Response,
        Syntax("url"),
        &[
            "url=\"rtsp://h/a b\" ssrc=00000001:seq=1",
            "url=\"rtsp://h/a#f\" ssrc=00000001:seq=1",
            "url=\"rtsp://h/%zz\" ssrc=00000001:seq=1",
        ],
    );
    refused(
        H::RtpInfo,
        Response,
        UnterminatedQuote,
        &["url=\"rtsp://h/a ssrc=00000001:seq=1"],
    );
    refused(
        H::RtpInfo,
        Response,
        Syntax("url"),
        &[
            "url=\"mailto:a@b\" ssrc=00000001:seq=1",
            "url=\"rtsp:a\" ssrc=00000001:seq=1",
            "url=\"rtsp://[x/\" ssrc=00000001:seq=1",
            "url=rtsp://h/a;seq=1;rtptime=2",
        ],
    );
    refused(
        H::RtpInfo,
        Response,
        Missing("url"),
        &["ssrc=00000001:seq=1", "seq=1"],
    );
    refused(
        H::RtpInfo,
        Response,
        Missing("ssrc"),
        &["url=\"rtsp://h/a\"", "url=\"rtsp://h/a\" seq=1"],
    );
    refused(
        H::RtpInfo,
        Response,
        Syntax("ssrc"),
        &[
            "url=\"rtsp://h/a\" ssrc=1:seq=1",
            "url=\"rtsp://h/a\" ssrc=0000000g:seq=1",
            "url=\"rtsp://h/a\" ssrc=00000001",
        ],
    );
    refused(
        H::RtpInfo,
        Response,
        Syntax("rtsp-info-spec"),
        &["url=\"rtsp://h/a\"ssrc=00000001:seq=1"],
    );
}

#[test]
fn session() {
    same(H::Session, Response, "aZ09$-_.+", &[]);
    same(
        H::Session,
        Response,
        "abc;timeout=9999999999999999999",
        &["abc ; TimeOut = 9999999999999999999"],
    );
    same(H::Session, Response, &"x".repeat(256), &[]);
    refused(
        H::Session,
        Response,
        Missing("session-id"),
        &["", ";timeout=5"],
    );
    refused(
        H::Session,
        Response,
        Syntax("session-id"),
        &["a b", "a,b", "\"abc\"", "a/b", "é", &"x".repeat(257)],
    );
    for (parameter, fault) in [
        ("timeout=x", Syntax("timeout")),
        ("timeout", Syntax("timeout")),
        ("timeout=\"5\"", Syntax("timeout")),
        ("timeout=10000000000000000000", Syntax("timeout")),
        ("", EmptyElement),
        ("x=y", NotUnderstood("parameter")),
        ("a b=c", Syntax("parameter")),
    ] {
        repaired(
            H::Session,
            Response,
            &format!("abc;{parameter}"),
            fault,
            "abc",
        );
    }
    repaired(
        H::Session,
        Response,
        "abc;timeout=5;timeout=6",
        Duplicate("timeout"),
        "abc;timeout=5",
    );
}

#[test]
fn a_zero_timeout_is_legal_and_not_used() {
    let fault = OutOfRange("timeout");
    set_aside(H::Session, Response, "abc;timeout=0", fault, "abc");
}

#[test]
fn terminate_reason() {
    same(
        H::TerminateReason,
        Request,
        "Server-Admin;time=20130618T161256Z;user-msg=\"Bye, \\\"you\\\"; é\";x=y;z=\"[::1]\"",
        &[
            "SERVER-ADMIN ; User-Msg = \"Bye, \\\"you\\\"; é\" ;x=\"y\"; TIME=20130618T161256Z;z=[::1]",
        ],
    );
    same(
        H::TerminateReason,
        Request,
        "Session-Timeout",
        &["session-timeout"],
    );
    same(
        H::TerminateReason,
        Request,
        "Internal-Error",
        &["internal-error"],
    );
    same(H::TerminateReason, Request, "x-moved;user-msg=\"\"", &[]);
    refused(
        H::TerminateReason,
        Request,
        Syntax("TR-Reason"),
        &["a b", "time=20130618T161256Z"],
    );
    for (parameter, fault) in [
        ("time=20130618T161256", Syntax("utc-time")),
        ("time", Syntax("utc-time")),
        ("user-msg=hello", Syntax("user-msg")),
        ("user-msg=\"a\\b\"", Syntax("user-msg")),
        ("user-msg=\"hello", UnterminatedQuote),
        ("a b", Syntax("TR-Parameter")),
        ("x=a b", Syntax("generic-param")),
        ("", EmptyElement),
    ] {
        repaired(
            H::TerminateReason,
            Request,
            &format!("Server-Admin;{parameter}"),
            fault,
            "Server-Admin",
        );
    }
    set_aside(
        H::TerminateReason,
        Request,
        "a;user-msg=\"b\";user-msg=\"c\"",
        Duplicate("user-msg"),
        "a;user-msg=\"b\"",
    );
    set_aside(
        H::TerminateReason,
        Request,
        "a;time=20130618T161256Z;time=20130618T161257Z",
        Duplicate("time"),
        "a;time=20130618T161256Z",
    );
}

#[test]
fn timestamp() {
    for verbatim in [
        "",
        ".",
        "00012.500",
        "1234567890123456789.123456789",
        ".5",
        "5.",
    ] {
        same(H::Timestamp, Request, verbatim, &[]);
    }
    same(
        H::Timestamp,
        Response,
        "007 0.5",
        &["007 .5", "007   000.500", "007 .500000000"],
    );
    same(H::Timestamp, Response, "1 0", &["1 .", "1 0."]);
    same(H::Timestamp, Response, "1 999999999.999999999", &[]);
    refused(
        H::Timestamp,
        Response,
        Syntax("timestamp-value"),
        &["x", "-1", "12345678901234567890", "1.1234567891", "1.2.3"],
    );
    repaired(H::Timestamp, Response, "7 x", Syntax("delay"), "7");
    repaired(H::Timestamp, Response, "7 1000000000", Syntax("delay"), "7");
    repaired(H::Timestamp, Response, "7 1 2", Syntax("delay"), "7");
}

#[test]
fn transport_spellings() {
    for side in [Request, Response] {
        same(
            H::Transport,
            side,
            "RTP/AVP/UDP;unicast",
            &["RTP/AVP;unicast", "rtp/avp/udp ; UNICAST"],
        );
        same(
            H::Transport,
            side,
            "RTP/AVPF/TCP;unicast;interleaved=4-5",
            &["Rtp/Avpf/Tcp;Interleaved = 004-005;Unicast"],
        );
        same(
            H::Transport,
            side,
            "RTP/AVP/TCP;unicast;interleaved=255;RTCP-mux",
            &["RTP/AVP/TCP;rtcp-MUX;unicast;interleaved=255"],
        );
        same(
            H::Transport,
            side,
            r#"RTP/AVP/UDP;unicast;dest_addr=":8000"/":8001";src_addr="[2001:db8::1]:9000"/"media.example:65535""#,
            &[
                r#"RTP/AVP;SRC_ADDR = "[2001:DB8:0:0::1]:9000" / "Media.Example:65535" ;unicast;Dest_Addr=":08000"/":8001";Mode = "play""#,
            ],
        );
        same(
            H::Transport,
            side,
            r#"RTP/AVP/UDP;unicast;dest_addr="a,b;c=d:1""#,
            &[],
        );
        same(
            H::Transport,
            side,
            r#"RTP/AVP/UDP;multicast;dest_addr="233.252.0.54:3456";ttl=255;layers=4294967295"#,
            &[
                r#"RTP/AVP;layers=4294967295;ttl=255;multicast;dest_addr="233.252.0.54:3456";mode="PLAY, Play""#,
            ],
        );
    }
    same(
        H::Transport,
        Response,
        "RTP/AVP/UDP;unicast;ssrc=4D12AB92/0DF876A3",
        &["RTP/AVP;ssrc=4d12ab92 / 0df876a3;unicast"],
    );
}

/// `spec` offered before one that can be used. Only text outside the grammar makes strict reading
/// refuse the offer; anything legal is an ignored entry with its reason, in both modes.
fn offered(spec: &str, reason: HeaderFault) {
    let value = format!("{spec}, RTP/AVP/TCP;unicast;interleaved=0-1");
    let broken = matches!(reason, Syntax(_) | UnterminatedQuote);
    for reading in [Reading::Strict, Reading::BestEffort] {
        let parsed = TransportOffer::parse(&value, &limits(), reading);
        if broken && reading == Reading::Strict {
            let error = parsed.unwrap_err();
            assert_eq!(
                (error.fault(), error.element()),
                (&reason, Some(0)),
                "{spec}"
            );
            continue;
        }
        let (offer, reports) = parsed.unwrap().into_parts();
        let [OfferEntry::Ignored(ignored), OfferEntry::Understood(_)] = offer.entries() else {
            panic!("{spec}: {offer:?}");
        };
        assert_eq!((ignored.raw(), ignored.reason()), (spec, &reason));
        let reports: Vec<_> = reports.iter().map(|r| (r.element(), r.fault())).collect();
        let expected = broken.then_some((Some(0), &reason));
        assert_eq!(reports, Vec::from_iter(expected), "{spec}, {reading}");
        assert_eq!(offer.to_string(), value);
    }
}

#[test]
fn interleaved_itself_says_that_the_media_is_interleaved() {
    // App. C.1.1; naming UDP contradicts C.2.
    for side in [Request, Response] {
        same(
            H::Transport,
            side,
            "RTP/AVP/TCP;unicast;interleaved=0-1",
            &["RTP/AVP;unicast;interleaved=0-1"],
        );
    }
}

#[test]
fn transport_faults() {
    let udp = "RTP/AVP/UDP;unicast";
    let tcp = "RTP/AVP/TCP;unicast;interleaved=0-1";
    for (parameter, fault) in [
        ("unicast=1", Syntax("unicast")),
        ("RTCP-mux=1", Syntax("RTCP-mux")),
        ("mode", Syntax("mode")),
        ("mode=PLAY", Syntax("mode")),
        ("mode=\"PLAY,\"", Syntax("mode")),
        ("mode=\"RECORD\"", NotUnderstood("mode")),
        ("mode=\"PLAY,RECORD\"", NotUnderstood("mode")),
        ("dest_addr=:8000", Syntax("dest_addr")),
        ("dest_addr=\":1\"/\":2\"/\":3\"", OutOfRange("dest_addr")),
        ("dest_addr=\"\"", Syntax("quoted-addr")),
        ("dest_addr=\"192.0.2.1\"", Missing("port")),
        ("dest_addr=\"[::1]\"", Missing("port")),
        ("dest_addr=\"192.0.2.1:\"", Missing("port")),
        ("dest_addr=\"foo:bar\"", NotUnderstood("address format")),
        ("dest_addr=\"foo\"", Missing("port")),
        ("dest_addr=\":000001\"", OutOfRange("port")),
        ("dest_addr=\":65536\"", OutOfRange("port")),
        ("dest_addr=\"::1:80\"", NotUnderstood("address format")),
        ("dest_addr=\"[v1.x]:80\"", NotUnderstood("address format")),
        ("src_addr=\"a b:80\"", NotUnderstood("address format")),
        ("src_addr=\":80", UnterminatedQuote),
        ("src_addr=\":80\\x\"", Syntax("transport parameter")),
        ("ttl=1", Conflict("multicast")),
        ("layers=2", Conflict("multicast")),
        ("ttl=256", OutOfRange("ttl")),
        ("ttl=0001", Syntax("ttl")),
        ("layers=0", OutOfRange("layers")),
        ("layers=4294967296", OutOfRange("layers")),
        ("layers=99999999999999999999999", OutOfRange("layers")),
        ("layers=x", Syntax("layers")),
        ("ttl=x", Syntax("ttl")),
        ("ssrc=123", Syntax("ssrc")),
        (
            "client_port=5000-5001",
            NotUnderstood("transport parameter"),
        ),
        ("setup=active", NotUnderstood("transport parameter")),
        ("a b", Syntax("transport parameter")),
        ("unicast", Duplicate("delivery")),
        ("multicast", Duplicate("delivery")),
    ] {
        let spec = format!("{udp};{parameter}");
        repaired(H::Transport, Response, &spec, fault.clone(), udp);
        offered(&spec, fault);
    }
    for (channels, fault) in [
        ("1-0", OutOfRange("interleaved")),
        ("1-1", OutOfRange("interleaved")),
        ("256", OutOfRange("interleaved")),
        ("0-1-2", Syntax("interleaved")),
        ("x", Syntax("interleaved")),
    ] {
        let value = format!("RTP/AVP/UDP;unicast;interleaved={channels}");
        repaired(H::Transport, Response, &value, fault.clone(), udp);
        offered(&value, fault);
    }
    for (spec, fault) in [
        ("RTP/AVP;unicast;ttl=5", Conflict("multicast")),
        (
            "RTP/AVP/UDP;unicast;interleaved=0-1",
            Conflict("lower transport"),
        ),
        (
            "RTP/AVP/TCP;multicast;interleaved=0-1",
            Conflict("multicast"),
        ),
        ("RTP/AVP/TCP;interleaved=0-1", Missing("delivery")),
        ("RTP/AVP", Missing("delivery")),
        (
            "RTP/AVP;unicast;interleaved=0;src_addr=\":1\"",
            Conflict("src_addr"),
        ),
    ] {
        offered(spec, fault);
    }
    repaired(
        H::Transport,
        Response,
        &format!("{tcp};dest_addr=\":1\""),
        Conflict("dest_addr"),
        tcp,
    );
    repaired(
        H::Transport,
        Response,
        &format!("{tcp};src_addr=\":1\""),
        Conflict("src_addr"),
        tcp,
    );
    repaired(
        H::Transport,
        Response,
        "RTP/AVP/UDP;unicast;interleaved=0-1",
        Conflict("lower transport"),
        tcp,
    );
    repaired(
        H::Transport,
        Response,
        "RTP/AVP/TCP;interleaved=0-1",
        Missing("delivery"),
        tcp,
    );
    repaired(
        H::Transport,
        Response,
        &format!("{tcp}, {udp}"),
        Duplicate("transport-spec"),
        tcp,
    );
    refused(
        H::Transport,
        Response,
        Conflict("multicast"),
        &["RTP/AVP/TCP;multicast;interleaved=0-1"],
    );
    refused(
        H::Transport,
        Response,
        Missing("delivery"),
        &["RTP/AVP/UDP"],
    );
    refused(H::Transport, Response, Empty, &[""]);
    refused(H::Transport, Request, Empty, &[""]);
    refused(
        H::Transport,
        Response,
        Syntax("transport-id"),
        &["RTP / AVP;unicast", "RTP//AVP;unicast", "a b"],
    );
    for (id, what) in [
        ("RAW/RAW/UDP", "transport protocol"),
        ("RTP", "transport protocol"),
        ("RTP/AVP/UDP/X", "transport protocol"),
        ("RTP/SAVP", "RTP profile"),
        ("RTP/AVP/DCCP", "lower transport"),
        ("RTP/AVP/TCP", "RTP over its own TCP connection"),
    ] {
        refused(
            H::Transport,
            Response,
            NotUnderstood(what),
            &[&format!("{id};unicast")],
        );
        let (offer, reports) = read(
            H::Transport,
            Request,
            format!("{id};unicast"),
            Reading::Strict,
        )
        .unwrap();
        assert_eq!(
            (offer.to_string(), reports),
            (format!("{id};unicast"), vec![])
        );
    }
}

#[test]
fn an_ssrc_in_a_request_is_ignored_as_the_rfc_says() {
    for reading in [Reading::Strict, Reading::BestEffort] {
        let value = "RTP/AVP/UDP;unicast;ssrc=00000001";
        let (offer, reports) = read(H::Transport, Request, value, reading).unwrap();
        assert_eq!(offer.to_string(), "RTP/AVP/UDP;unicast");
        assert_eq!(reports, [NotUnderstood("ssrc")]);
    }
}

#[test]
fn a_broken_parameter_outweighs_one_that_is_not_understood() {
    for value in [
        "RTP/AVP/UDP;unicast;client_port=1-2;ttl=x",
        "RTP/AVP/UDP;unicast;ttl=x;client_port=1-2",
    ] {
        let strict = read(H::Transport, Request, value, Reading::Strict);
        assert_eq!(strict, Err(Syntax("ttl")), "{value}");
        let (_, reports) = read(H::Transport, Request, value, Reading::BestEffort).unwrap();
        assert_eq!(reports, [Syntax("ttl")], "{value}");
    }
}

#[test]
fn a_time_holds_what_the_grammar_allows_and_only_the_conversion_is_limited() {
    let leap = OutOfRange("leap second");
    let late = OutOfRange("timestamp");
    for (text, second, converts) in [
        ("99991231T235959.999999999Z", false, Err(late.clone())),
        ("99991231T000000Z", false, Err(late.clone())),
        ("99991230T215959Z", false, Ok("9999-12-30T21:59:59Z")),
        ("20161231T235960.25Z", true, Err(leap.clone())),
        ("99991231T235960Z", true, Err(leap.clone())),
        ("00000101T000000Z", false, Ok("0000-01-01T00:00:00Z")),
        ("19961108T143720.25Z", false, Ok("1996-11-08T14:37:20.25Z")),
    ] {
        same(H::Range, Request, &format!("clock={text}-"), &[]);
        let value = format!("Time-Limited={text}");
        same(H::MediaProperties, Response, &value, &[]);
        let parsed = MediaProperties::parse(&value, &limits(), Reading::Strict).unwrap();
        let Some(Retention::TimeLimited(until)) = parsed.value().retention() else {
            panic!("{parsed:?}");
        };
        assert_eq!(until.is_leap_second(), second, "{text}");
        let converts = converts.map(|at: &str| at.parse().unwrap());
        assert_eq!(until.timestamp(), converts, "{text}");
    }
    let limited = |text: &str| {
        let value = format!("Time-Limited={text}");
        let parsed = MediaProperties::parse(&value, &limits(), Reading::Strict).unwrap();
        parsed.value().retention().unwrap()
    };
    let order = [
        "20161231T235959.9Z",
        "20161231T235960Z",
        "20161231T235960.5Z",
        "20170101T000000Z",
    ];
    let times = order.map(|text| match limited(text) {
        Retention::TimeLimited(at) => at,
        other => panic!("{other}"),
    });
    assert!(times.is_sorted_by(|a, b| a < b), "{times:?}");

    for (text, canonical, converts) in [
        (
            "Sat, 31 Dec 2016 23:59:60 GMT",
            "Sat, 31 Dec 2016 23:59:60 +0000",
            Err(leap.clone()),
        ),
        (
            "31 Dec 2016 18:59:60 (a: b:1) -0500",
            "Sat, 31 Dec 2016 23:59:60 +0000",
            Err(leap),
        ),
        (
            "Fri, 31 Dec 9999 23:59:59 GMT",
            "Fri, 31 Dec 9999 23:59:59 +0000",
            Err(late),
        ),
        (
            "Fri, 20 Dec 2013 10:20:59 GMT (at 10:20:60)",
            "Fri, 20 Dec 2013 10:20:59 +0000",
            Ok("2013-12-20T10:20:59Z"),
        ),
    ] {
        same(H::Date, Request, canonical, &[text]);
        let date = Date::parse(text, &limits(), Reading::Strict).unwrap();
        let converts = converts.map(|at: &str| at.parse().unwrap());
        assert_eq!(date.value().timestamp(), converts, "{text}");
    }
    refused(
        H::Date,
        Request,
        OutOfRange("date-time"),
        &[
            "Fri, 20 Dec 2013 10:20:60 GMT",
            "Sat, 31 Dec 2016 23:59:60 +0100",
            "Fri, 31 Dec 9999 23:59:59 -0100",
        ],
    );
}

#[test]
fn an_error_names_the_first_fault_and_keeps_the_reports() {
    let info = |value: &str, reading| RtpInfo::parse(value, &limits(), reading);
    for reading in [Reading::Strict, Reading::BestEffort] {
        let error = info(r#"url="a" ssrc=0A13C760:seq=99999"#, reading).unwrap_err();
        assert_eq!(
            error.to_string(),
            "invalid RTP-Info header: seq: value out of range"
        );
        assert_eq!(error.element(), Some(0));
        let reports: Vec<_> = error.reports().iter().map(|r| r.fault().clone()).collect();
        assert_eq!(reports, [OutOfRange("seq")], "{reading}");
    }
    let lost = r#"url="a" ssrc=0A13C760:seq=x;rtptime=4294967296, url="b", url="c d""#;
    let error = info(lost, Reading::BestEffort).unwrap_err();
    assert_eq!((error.fault(), error.element()), (&Syntax("seq"), Some(0)));
    let reports: Vec<_> = error
        .reports()
        .iter()
        .map(|r| (r.element(), r.fault().clone()))
        .collect();
    assert_eq!(
        reports,
        [
            (Some(0), Syntax("seq")),
            (Some(0), OutOfRange("rtptime")),
            (Some(1), Missing("ssrc")),
            (Some(2), Syntax("url")),
        ]
    );
    let strict = info(r#"url="a" ssrc=0A13C760:seq=1, url="b""#, Reading::Strict).unwrap_err();
    assert_eq!(
        (strict.fault(), strict.element()),
        (&Missing("ssrc"), Some(1))
    );
}

#[test]
fn a_report_says_which_element_it_is_about() {
    let elements = |header: H, side, value: &str| match (header, side) {
        (H::MediaProperties, _) => {
            let parsed = MediaProperties::parse(value, &limits(), Reading::BestEffort).unwrap();
            parsed
                .reports()
                .iter()
                .map(|r| r.element())
                .collect::<Vec<_>>()
        }
        _ => {
            let parsed = Session::parse(value, &limits(), Reading::BestEffort).unwrap();
            parsed.reports().iter().map(|r| r.element()).collect()
        }
    };
    let value = "Dynamic, , Scales=\"1, 0, x\", Unlimited=1";
    assert_eq!(
        elements(H::MediaProperties, Response, value),
        [Some(1), Some(2), Some(2), Some(3)],
        "an inner list keeps the position in the header's own list"
    );
    assert_eq!(elements(H::Session, Response, "abc;x=y"), [None]);
}

#[test]
fn a_time_range_that_is_legal_and_impossible_does_not_lose_the_others() {
    set_aside(
        H::MediaRange,
        Response,
        "npt=1-2, npt=0:60:00-",
        OutOfRange("npt-time"),
        "npt=1-2",
    );
    set_aside(
        H::TerminateReason,
        Request,
        "Server-Admin;time=20130230T000000Z",
        OutOfRange("utc-time"),
        "Server-Admin",
    );
}

#[test]
fn repeated_header_lines_are_one_value() {
    let lines = [&b"RTP/AVP;multicast"[..], b"RTP/AVP;unicast"];
    let joined = H::Transport.join_lines(lines).unwrap();
    let (offer, _) = read(H::Transport, Request, joined, Reading::Strict).unwrap();
    assert_eq!(
        offer.to_string(),
        "RTP/AVP/UDP;multicast, RTP/AVP/UDP;unicast"
    );

    // Joined, these two would read as one reason phrase.
    let status = r#"cseq=1 status=200 reason="a""#;
    let error = H::RequestStatus.join_lines([status, status]).unwrap_err();
    assert_eq!(error.fault(), &Duplicate("header line"));
    let once = H::RequestStatus.join_lines([status]).unwrap();
    assert_eq!(once, status.as_bytes());
    let none = H::Range.join_lines::<&str>([]).unwrap_err();
    assert_eq!(none.fault(), &Empty);
    for lines in [
        ["", "play.basic"],
        ["play.basic", ""],
        [" \t", "play.basic"],
    ] {
        let joined = H::Supported.join_lines(lines).unwrap();
        assert_eq!(joined, b"play.basic", "an empty line adds no element");
        read(H::Supported, Request, joined, Reading::Strict).unwrap();
    }
    for &header in H::ALL {
        let both = header.join_lines(["", ""]);
        assert_eq!(both.is_ok(), header.is_list(), "{header}");
    }
}

#[test]
fn a_stream_url_is_resolved_by_whoever_knows_the_request_uri() {
    let info = |value: &str| RtpInfo::parse(value, &limits(), Reading::Strict).unwrap();
    let parsed = info(r#"url="c" ssrc=00000001:seq=1"#);
    let stream = &parsed.value().streams()[0];
    // `Url` leaves a `|` alone. RFC 3986 has none, and it is the caller's own URI.
    let base = "rtsp://h/a|b/".parse().unwrap();
    assert_eq!(stream.resolve(&base).unwrap().as_str(), "rtsp://h/a|b/c");
    let mail = "mailto:a@b".parse().unwrap();
    assert_eq!(stream.resolve(&mail), Err(Conflict("url")));
    assert_eq!(stream.reference(), "c");
}

#[test]
fn an_ignored_specification_gives_its_first_reason() {
    let unknown = NotUnderstood("transport parameter");
    offered("RTP/AVP;unicast;client_port=1-2;ttl=256", unknown);
    offered("RTP/AVP;unicast;ttl=256;client_port=1-2", OutOfRange("ttl"));
}

#[test]
fn message_tags() {
    let what = "opaque-tag";
    for text in ["\"\"", "W/\"\"", "\"W/\\\"\""] {
        same(H::MTag, Request, text, &[]);
    }
    refused(
        H::MTag,
        Request,
        HeaderFault::Syntax(what),
        &[
            "a",
            "w/\"a\"",
            "W/ \"a\"",
            "W/",
            "\"a\"b",
            "\"a\", \"b\"",
            "*",
            "",
        ],
    );
    refused(H::MTag, Request, HeaderFault::UnterminatedQuote, &["\"a"]);
    same(H::IfNoneMatch, Request, "\"*\"", &[]);
    same(
        H::IfNoneMatch,
        Request,
        "\"a,b\", W/\"a\"",
        &["\"a,b\",W/\"a\""],
    );
    refused(H::IfMatch, Request, HeaderFault::Syntax(what), &["a", "**"]);
    refused(H::IfMatch, Request, HeaderFault::Empty, &[""]);
    repaired(
        H::IfMatch,
        Request,
        "\"a\", *",
        HeaderFault::Syntax(what),
        "\"a\"",
    );
}
