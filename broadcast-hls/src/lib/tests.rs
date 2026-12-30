use super::*;

#[cfg(test)]
pub(crate) fn test_limits() -> crate::limits::Limits {
    crate::limits::Limits {
        max_playlist_bytes: 4 << 20,
        max_segments: 1_000_000,
        max_segment_bytes: 64 << 20,
    }
}

#[test]
fn tolerant_master_read_round_trips_through_strict_parse() {
    let text = "#EXTM3U\n\
#EXT-X-VERSION:6\n\
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a1\",LANGUAGE=\"en\",NAME=\"English\",DEFAULT=YES,AUTOSELECT=YES,URI=\"a1.m3u8\"\n\
#EXT-X-STREAM-INF:BANDWIDTH=1000000,CODECS=\"avc1.64001e,mp4a.40.2\",AUDIO=\"a1\",CLOSED-CAPTIONS=NONE\n\
low.m3u8\n\
#EXT-X-I-FRAME-STREAM-INF:BANDWIDTH=100000,URI=\"iframe.m3u8\"\n";
    let options = MasterPlaylistParseOptions::tolerant();
    assert!(options.is_tolerant());
    let tolerant = MasterPlaylist::parse_tolerant(text, &test_limits()).expect("tolerant read");
    assert_eq!(tolerant.media_source(0).expect("media source").line(), 3);
    assert_eq!(
        tolerant.variant_source(0).expect("variant source").line(),
        4
    );
    assert_eq!(
        tolerant
            .iframe_variant_source(0)
            .expect("iframe source")
            .line(),
        6
    );
    let rendered = tolerant.to_m3u8().expect("render");
    let strict = MasterPlaylist::parse(&rendered, &test_limits()).expect("strict parse");
    // Strict parse does not record provenance; compare the typed model.
    assert_eq!(&strict, tolerant.playlist());
}

#[test]
fn tolerant_master_read_keeps_invalid_attribute_values_and_quoting() {
    let text = "#EXTM3U\n\
#EXT-X-MEDIA:TYPE=BOGUS,GROUP-ID=\"\",NAME=\"\",DEFAULT=MAYBE,AUTOSELECT=NO,URI=\"cc.m3u8\",BIT-DEPTH=word,SAMPLE-RATE=zero,INSTREAM-ID=\"CC99\"\n\
#EXT-X-MEDIA:TYPE=CLOSED-CAPTIONS,GROUP-ID=\"cc\",NAME=\"CC1\",INSTREAM-ID=CC1\n\
#EXT-X-STREAM-INF:BANDWIDTH=bad,FRAME-RATE=nope,CLOSED-CAPTIONS=\"NONE\"\n\
bad.m3u8\n";
    let parsed = MasterPlaylist::parse_tolerant(text, &test_limits()).expect("tolerant read");
    assert_eq!(parsed.media.len(), 2);
    let raw = parsed.media_source(0).expect("media source").attrs();
    let get =
        |name: &str| -> &crate::AttrValue { &raw.iter().find(|(k, _)| k == name).expect(name).1 };
    assert_eq!(get("TYPE").as_str(), "BOGUS");
    assert!(!get("TYPE").is_quoted());
    assert_eq!(get("GROUP-ID").as_str(), "");
    assert!(get("GROUP-ID").is_quoted());
    assert_eq!(get("NAME").as_str(), "");
    assert_eq!(get("DEFAULT").as_str(), "MAYBE");
    assert!(!get("DEFAULT").is_quoted());
    assert_eq!(get("BIT-DEPTH").as_str(), "word");
    assert_eq!(get("INSTREAM-ID").as_str(), "CC99");
    assert!(get("INSTREAM-ID").is_quoted());
    assert_eq!(parsed.media_source(0).expect("media source").line(), 2);
    assert_eq!(parsed.media[0].uri.as_deref(), Some("cc.m3u8"));
    assert!(!parsed.media[0].default);
    assert_eq!(parsed.media[0].bit_depth, Some(0));
    assert_eq!(parsed.variant_source(0).expect("variant source").line(), 4);
    assert_eq!(parsed.variants[0].bandwidth, 0);
    assert_eq!(
        parsed.variants[0].frame_rate,
        Some(FrameRate::from_millihertz(0))
    );
    match &parsed.variants[0].closed_captions {
        Some(ClosedCaptionsRef::Group(group)) => assert_eq!(group, "NONE"),
        other => panic!("quoted CLOSED-CAPTIONS must stay a group: {other:?}"),
    }
    let cc = parsed.variant_source(0).expect("variant source").attrs();
    let cc_none = &cc.iter().find(|(k, _)| k == "CLOSED-CAPTIONS").unwrap().1;
    assert_eq!(cc_none.as_str(), "NONE");
    assert!(cc_none.is_quoted());
    assert_eq!(parsed.media[1].instream_id, Some(InstreamId::Cc(1)));
}

#[test]
fn tolerant_master_read_keeps_duplicate_groups_and_bare_cc_none() {
    let text = "#EXTM3U\n\
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",NAME=\"one\",DEFAULT=YES,AUTOSELECT=YES\n\
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",NAME=\"one\",DEFAULT=YES,AUTOSELECT=YES\n\
#EXT-X-STREAM-INF:BANDWIDTH=1000,CLOSED-CAPTIONS=NONE\nlow.m3u8\n";
    let parsed = MasterPlaylist::parse_tolerant(text, &test_limits()).expect("tolerant read");
    assert_eq!(parsed.media.len(), 2);
    let cc = parsed
        .variant_source(0)
        .expect("variant source")
        .attrs()
        .iter()
        .find(|(name, _)| name == "CLOSED-CAPTIONS")
        .map(|(_, value)| value)
        .expect("raw CLOSED-CAPTIONS");
    assert_eq!(cc.as_str(), "NONE");
    assert!(!cc.is_quoted());
    assert_eq!(
        parsed.variants[0].closed_captions,
        Some(ClosedCaptionsRef::None)
    );
}

#[test]
fn media_rendition_validation_reports_the_same_reason_on_parse_and_render() {
    let cases: &[(&str, &str)] = &[
        (
            "#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=g,NAME=n,FORCED=YES\n",
            "EXT-X-MEDIA FORCED MUST NOT be present unless TYPE is SUBTITLES",
        ),
        (
            "#EXTM3U\n#EXT-X-MEDIA:TYPE=VIDEO,GROUP-ID=g,NAME=n,BIT-DEPTH=16\n",
            "EXT-X-MEDIA BIT-DEPTH MUST NOT be present unless TYPE is AUDIO",
        ),
    ];
    for (input, reason) in cases {
        let parsed = MasterPlaylist::parse(input, &test_limits());
        assert!(parsed.is_err(), "expected parse rejection: {input}");
        assert!(parsed.unwrap_err().to_string().contains(reason), "{input}");
    }

    let valid = "#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=g,NAME=n\n";
    let mut playlist = MasterPlaylist::parse(valid, &test_limits()).expect("valid rendition");
    playlist.media[0].forced = true;
    let rendered = playlist.to_m3u8();
    assert!(rendered.is_err());
    assert!(rendered.unwrap_err().to_string().contains(cases[0].1));
}

#[test]
fn render_iv_is_uppercase_zero_padded_hex() {
    let mut iv = [0u8; KEY_MATERIAL_LEN];
    iv[0] = 0x0a;
    iv[KEY_MATERIAL_LEN - 1] = 0xff;
    assert_eq!(render_iv(&iv), "0x0A0000000000000000000000000000FF");
}

#[test]
fn parse_iv_decodes_exactly_sixteen_bytes_in_either_case() {
    let want = [
        0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0xef,
        0xff,
    ];
    assert_eq!(
        parse_iv("0x000102030405060708090a0b0c0defff").unwrap(),
        want
    );
    assert_eq!(
        parse_iv("0X000102030405060708090A0B0C0DEFFF").unwrap(),
        want
    );
    for bad in [
        "000102030405060708090a0b0c0defff",
        "0x000102030405060708090a0b0c0def",
        "0x000102030405060708090a0b0c0defff00",
        "0x000102030405060708090a0b0c0defgf",
        "0x+00102030405060708090a0b0c0defff",
    ] {
        assert!(matches!(parse_iv(bad), Err(Error::InvalidIv { value }) if value == bad));
    }
}

/// RFC 8216 §4.3.2.6: `EXT-X-PROGRAM-DATE-TIME` is an ISO 8601 date-time. A zone-less
/// date-time is accepted (taken as UTC), a bare date is not a date-time.
#[test]
fn program_date_time_requires_a_time_but_not_a_zone() {
    let zone_less = ProgramDateTime::parse("2026-10-02T10:00:00").expect("zone-less date-time");
    let utc = ProgramDateTime::parse("2026-10-02T10:00:00Z").expect("UTC date-time");
    assert_eq!(zone_less, utc);
    assert!(ProgramDateTime::parse("2026-10-02").is_err(), "a bare date");
    assert!(
        ProgramDateTime::parse(" 2026-10-02 ").is_err(),
        "a padded bare date"
    );
}

use alloc::vec;

/// A duration is written with its own digits, never with those of a sum of
/// two `f64` (`Duration::as_secs_f64` gives 2.2800000000000002 for 2.28 s).
#[test]
fn a_duration_is_written_with_its_own_digits() {
    for nanos in [2_280_000_000u64, 1_100_000_001, 4_010_666_667, 16_683_333] {
        let duration = Duration::from_nanos(nanos);
        let written = format_secs(DecimalSeconds::from_duration(duration));
        let (whole, fraction) = written.split_once('.').expect("a fraction");
        assert!(fraction.len() <= 9, "{written}");
        let digits = format!("{whole}{fraction:0<9}");
        assert_eq!(digits.parse::<u64>(), Ok(nanos), "{written}");
    }
}

/// A `Duration` is always a valid decimal-seconds value, so the
/// duration constructors need no validation and never panic.
#[test]
fn a_duration_is_always_valid_decimal_seconds() {
    assert_eq!(
        DecimalSeconds::from_duration(Duration::from_millis(500)).get(),
        0.5
    );
    assert_eq!(
        DecimalSeconds::from_duration(Duration::ZERO),
        DecimalSeconds::ZERO
    );
    assert_eq!(
        DecimalSeconds::from_duration(Duration::from_secs(4)).get(),
        4.0
    );
    assert_eq!(
        DecimalSeconds::from_duration_scaled(Duration::from_millis(500), 3.0).get(),
        1.5
    );
    assert_eq!(
        DecimalSeconds::from_duration_scaled(Duration::ZERO, 3.0),
        DecimalSeconds::ZERO
    );
    // a product that would overflow saturates at a finite value rather than
    // becoming an infinity no renderer may emit
    let huge = DecimalSeconds::from_duration_scaled(Duration::MAX, f64::MAX);
    assert!(huge.get().is_finite());
    assert!(DecimalSeconds::new(huge.get()).is_ok());
}

fn seg(uri: &str, duration: f64) -> MediaSegment {
    MediaSegment {
        uri: uri.into(),
        duration: DecimalSeconds::new(duration).unwrap(),
        discontinuous: false,
        parts: vec![],
        ..Default::default()
    }
}

fn seg_disc(uri: &str, duration: f64) -> MediaSegment {
    MediaSegment {
        uri: uri.into(),
        duration: DecimalSeconds::new(duration).unwrap(),
        discontinuous: true,
        parts: vec![],
        ..Default::default()
    }
}

fn playlist(segments: Vec<MediaSegment>) -> MediaPlaylist {
    MediaPlaylist {
        version: 3,
        target_duration: 10,
        msn: MediaSequence::new(0),
        discontinuity_sequence: 0,
        segments,
        endlist: true,
        extra_tags: vec![],
        low_latency: None,
        iframes_only: false,
        open_segment: None,
        ..Default::default()
    }
}

#[test]
fn media_playlist_basic() {
    let pl = MediaPlaylist {
        version: 3,
        target_duration: 10,
        msn: MediaSequence::new(0),
        discontinuity_sequence: 0,
        segments: vec![
            seg("seg0.m4s", 9.009),
            seg("seg1.m4s", 9.009),
            seg("seg2.m4s", 3.003),
        ],
        endlist: true,
        extra_tags: vec![],
        low_latency: None,
        iframes_only: false,
        open_segment: None,
        ..Default::default()
    };
    let out = pl.to_m3u8().unwrap();
    assert!(out.starts_with("#EXTM3U\n"));
    assert!(out.contains("#EXT-X-TARGETDURATION:10\n"));
    assert!(out.contains("#EXT-X-MEDIA-SEQUENCE:0\n"));
    assert_eq!(out.matches("#EXTINF:").count(), 3);
    assert!(out.ends_with("#EXT-X-ENDLIST\n"));
    // No discontinuity sequence when 0.
    assert!(!out.contains("#EXT-X-DISCONTINUITY-SEQUENCE"));
}

#[test]
fn media_playlist_no_endlist() {
    let pl = MediaPlaylist {
        version: 7,
        target_duration: 6,
        msn: MediaSequence::new(42),
        discontinuity_sequence: 0,
        segments: vec![seg("seg.m4s", 6.000)],
        endlist: false,
        extra_tags: vec![],
        low_latency: None,
        iframes_only: false,
        open_segment: None,
        ..Default::default()
    };
    let out = pl.to_m3u8().unwrap();
    assert!(out.starts_with("#EXTM3U\n"));
    assert!(out.contains("#EXT-X-VERSION:7\n"));
    assert!(!out.contains("#EXT-X-ENDLIST"));
}

#[test]
fn master_playlist_basic() {
    let pl = MasterPlaylist {
        version: 6,
        media: vec![],
        variants: vec![
            Variant {
                bandwidth: 300_000,
                average_bandwidth: None,
                frame_rate: None,
                codecs: Some("avc1.64001e,mp4a.40.2".into()),
                resolution: Some((640, 360)),
                uri: "v300/index.m3u8".into(),
                ..Default::default()
            },
            Variant {
                bandwidth: 800_000,
                average_bandwidth: None,
                frame_rate: None,
                codecs: Some("avc1.640028,mp4a.40.2".into()),
                resolution: Some((1280, 720)),
                uri: "v800/index.m3u8".into(),
                ..Default::default()
            },
        ],
        iframe_variants: vec![],
        ..Default::default()
    };
    let out = pl.to_m3u8().unwrap();
    assert!(out.starts_with("#EXTM3U\n"));
    assert_eq!(out.matches("#EXT-X-STREAM-INF:").count(), 2);
    assert!(out.contains("v300/index.m3u8"));
    assert!(out.contains("v800/index.m3u8"));
    assert!(out.contains("RESOLUTION=640x360"));
    assert!(out.contains("RESOLUTION=1280x720"));
}

#[test]
fn master_playlist_no_resolution() {
    let pl = MasterPlaylist {
        version: 6,
        media: vec![],
        variants: vec![Variant {
            bandwidth: 1_000_000,
            average_bandwidth: None,
            frame_rate: None,
            codecs: Some("avc1.640028".into()),
            resolution: None,
            uri: "v1k/index.m3u8".into(),
            audio: None,
            video: None,
            subtitles: None,
            closed_captions: None,
            extra_attrs: Vec::new(),
        }],
        iframe_variants: vec![],
        ..Default::default()
    };
    let out = pl.to_m3u8().unwrap();
    assert!(!out.contains("RESOLUTION"));
    assert!(out.contains("#EXT-X-STREAM-INF:BANDWIDTH=1000000,CODECS=\"avc1.640028\""));
}

/// RFC 8216bis §4.4.6.2: `AVERAGE-BANDWIDTH` renders immediately after
/// `BANDWIDTH`, and a `Variant` built with the attribute round-trips
/// (render -> parse) with the same value.
#[test]
fn master_playlist_renders_average_bandwidth_after_bandwidth() {
    let pl = MasterPlaylist {
        media: vec![],
        variants: vec![Variant {
            bandwidth: 2_523_597,
            average_bandwidth: Some(2_190_673),
            frame_rate: None,
            codecs: Some("avc1.640020,mp4a.40.2".into()),
            uri: "v540/index.m3u8".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let out = pl.to_m3u8().unwrap();
    assert!(
        out.contains(
            "#EXT-X-STREAM-INF:BANDWIDTH=2523597,AVERAGE-BANDWIDTH=2190673,\
             CODECS=\"avc1.640020,mp4a.40.2\""
        ),
        "out: {out}"
    );
    let reparsed = MasterPlaylist::parse(&out, &test_limits()).unwrap();
    assert_eq!(reparsed.variants, pl.variants, "render -> parse must equal");
    assert_eq!(reparsed.variants[0].average_bandwidth, Some(2_190_673));
}

/// A `Variant` with no `AVERAGE-BANDWIDTH` renders no attribute and
/// round-trips as `None` (the attribute is optional on parse).
#[test]
fn master_playlist_omits_absent_average_bandwidth_and_round_trips_none() {
    let pl = MasterPlaylist {
        media: vec![],
        variants: vec![Variant {
            bandwidth: 800_000,
            average_bandwidth: None,
            frame_rate: None,
            codecs: Some("avc1.640028,mp4a.40.2".into()),
            uri: "v800/index.m3u8".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let out = pl.to_m3u8().unwrap();
    assert!(!out.contains("AVERAGE-BANDWIDTH"), "out: {out}");
    let reparsed = MasterPlaylist::parse(&out, &test_limits()).unwrap();
    assert_eq!(reparsed.variants, pl.variants, "render -> parse must equal");
    assert_eq!(reparsed.variants[0].average_bandwidth, None);
}

/// A non-decimal `AVERAGE-BANDWIDTH` is a structured parse error, like
/// `BANDWIDTH` (RFC 8216bis §4.2 `decimal-integer`).
#[test]
fn average_bandwidth_must_be_a_decimal_integer() {
    let text = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1000,AVERAGE-BANDWIDTH=12x\nv/index.m3u8\n";
    let err = MasterPlaylist::parse(text, &test_limits()).unwrap_err();
    match err {
        Error::HlsParse { reason, .. } => {
            assert!(reason.contains("AVERAGE-BANDWIDTH"), "reason: {reason}");
        }
        other => panic!("expected HlsParse, got {other:?}"),
    }
}

/// RFC 8216bis §4.4.6.2: `AVERAGE-BANDWIDTH` on
/// `#EXT-X-I-FRAME-STREAM-INF` renders immediately after `BANDWIDTH` and
/// round-trips (render -> parse) with the same value.
#[test]
fn iframe_variant_renders_average_bandwidth_after_bandwidth() {
    let pl = MasterPlaylist {
        iframe_variants: vec![IFrameVariant {
            bandwidth: 200_000,
            average_bandwidth: Some(150_000),
            codecs: Some("hvc1.1.6.L93.B0".into()),
            resolution: Some((320, 240)),
            uri: "iframe.m3u8".into(),
            extra_attrs: Vec::new(),
        }],
        ..Default::default()
    };
    let out = pl.to_m3u8().unwrap();
    assert!(
        out.contains("#EXT-X-I-FRAME-STREAM-INF:BANDWIDTH=200000,AVERAGE-BANDWIDTH=150000,"),
        "out: {out}"
    );
    let reparsed = MasterPlaylist::parse(&out, &test_limits()).unwrap();
    assert_eq!(reparsed.iframe_variants, pl.iframe_variants);
    assert_eq!(reparsed.iframe_variants[0].average_bandwidth, Some(150_000));
}

/// An I-frame variant with no `AVERAGE-BANDWIDTH` renders no attribute
/// and round-trips as `None`.
#[test]
fn iframe_variant_omits_absent_average_bandwidth_and_round_trips_none() {
    let pl = MasterPlaylist {
        iframe_variants: vec![IFrameVariant {
            bandwidth: 200_000,
            average_bandwidth: None,
            codecs: Some("hvc1.1.6.L93.B0".into()),
            resolution: Some((320, 240)),
            uri: "iframe.m3u8".into(),
            extra_attrs: Vec::new(),
        }],
        ..Default::default()
    };
    let out = pl.to_m3u8().unwrap();
    assert!(!out.contains("AVERAGE-BANDWIDTH"), "out: {out}");
    let reparsed = MasterPlaylist::parse(&out, &test_limits()).unwrap();
    assert_eq!(reparsed.iframe_variants, pl.iframe_variants);
    assert_eq!(reparsed.iframe_variants[0].average_bandwidth, None);
}

/// A parsed I-frame `#EXT-X-I-FRAME-STREAM-INF` line carrying
/// `AVERAGE-BANDWIDTH` exposes it on the typed field and NOT in
/// `extra_attrs`.
#[test]
fn iframe_variant_average_bandwidth_not_retained_in_extra_attrs() {
    let text =
        "#EXTM3U\n#EXT-X-I-FRAME-STREAM-INF:BANDWIDTH=1000,AVERAGE-BANDWIDTH=1200,URI=\"i.m3u8\"\n";
    let pl = MasterPlaylist::parse(text, &test_limits()).unwrap();
    assert_eq!(pl.iframe_variants[0].average_bandwidth, Some(1200));
    assert!(
        pl.iframe_variants[0].extra_attrs.is_empty(),
        "extra_attrs: {:?}",
        pl.iframe_variants[0].extra_attrs
    );
    assert!(
        !pl.iframe_variants[0]
            .extra_attrs
            .iter()
            .any(|(k, _)| k == "AVERAGE-BANDWIDTH")
    );
}

/// A non-decimal `AVERAGE-BANDWIDTH` on an I-frame variant is a
/// structured parse error, like `BANDWIDTH`.
#[test]
fn iframe_average_bandwidth_must_be_a_decimal_integer() {
    let text =
        "#EXTM3U\n#EXT-X-I-FRAME-STREAM-INF:BANDWIDTH=1000,AVERAGE-BANDWIDTH=12x,URI=\"i.m3u8\"\n";
    let err = MasterPlaylist::parse(text, &test_limits()).unwrap_err();
    match err {
        Error::HlsParse { reason, .. } => {
            assert!(reason.contains("AVERAGE-BANDWIDTH"), "reason: {reason}");
        }
        other => panic!("expected HlsParse, got {other:?}"),
    }
}

/// RFC 8216bis §4.4.6.2 / Apple 9.15: `FRAME-RATE` renders after
/// `RESOLUTION` as an exact 3-decimal millihertz value and round-trips.
#[test]
fn master_playlist_renders_frame_rate_after_resolution() {
    let pl = MasterPlaylist {
        media: vec![],
        variants: vec![Variant {
            bandwidth: 1_000_000,
            average_bandwidth: None,
            codecs: Some("avc1.640028".into()),
            resolution: Some((1280, 720)),
            frame_rate: Some(FrameRate::from_millihertz(29_970)),
            uri: "v/index.m3u8".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let out = pl.to_m3u8().unwrap();
    assert!(
        out.contains("RESOLUTION=1280x720,FRAME-RATE=29.970"),
        "out: {out}"
    );
    let reparsed = MasterPlaylist::parse(&out, &test_limits()).unwrap();
    assert_eq!(reparsed.variants, pl.variants);
    assert_eq!(
        reparsed.variants[0].frame_rate,
        Some(FrameRate::from_millihertz(29_970))
    );
}

/// A `Variant` with no `FRAME-RATE` renders no attribute and round-trips
/// as `None`.
#[test]
fn master_playlist_omits_absent_frame_rate_and_round_trips_none() {
    let pl = MasterPlaylist {
        media: vec![],
        variants: vec![Variant {
            bandwidth: 800_000,
            average_bandwidth: None,
            codecs: Some("avc1.640028".into()),
            resolution: None,
            frame_rate: None,
            uri: "v/index.m3u8".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let out = pl.to_m3u8().unwrap();
    assert!(!out.contains("FRAME-RATE"), "out: {out}");
    let reparsed = MasterPlaylist::parse(&out, &test_limits()).unwrap();
    assert_eq!(reparsed.variants[0].frame_rate, None);
}

/// Parse `FRAME-RATE` decimal-floating-point values, rounding half-up to
/// three decimals into millihertz.
#[test]
fn frame_rate_parses_various_forms() {
    for (text, expected) in [
        ("30", 30_000u32),
        ("29.97", 29_970u32),
        ("29.9704", 29_970u32),
    ] {
        let src =
            format!("#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1000,FRAME-RATE={text}\nv/index.m3u8\n");
        let parsed = MasterPlaylist::parse(&src, &test_limits()).unwrap();
        assert_eq!(
            parsed.variants[0].frame_rate,
            Some(FrameRate::from_millihertz(expected)),
            "text={text}"
        );
    }
}

/// `FRAME-RATE` parse rejects empty / negative / exponent / non-numeric
/// values with a structured `HlsParse` error naming the attribute.
#[test]
fn frame_rate_rejects_invalid_values() {
    for value in ["", "-1", "1e3", "abc", "1.2.3"] {
        let src =
            format!("#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1000,FRAME-RATE={value}\nv/index.m3u8\n");
        let err = MasterPlaylist::parse(&src, &test_limits()).unwrap_err();
        match err {
            Error::HlsParse { reason, .. } => {
                assert!(
                    reason.contains("FRAME-RATE"),
                    "value={value:?} reason={reason}"
                );
            }
            other => panic!("value={value:?} expected HlsParse, got {other:?}"),
        }
    }
}

/// The 3-decimal `#EXTINF` form (`9.009` — what every RFC 8216 example
/// and every existing consumer expects) is kept for genuinely fractional
/// durations.
#[test]
fn extinf_three_decimals() {
    let pl = playlist(vec![seg("s.m4s", 9.009)]);
    let out = pl.to_m3u8().unwrap();
    assert!(out.contains("#EXTINF:9.009,\n"), "{out}");
}

/// RFC 8216bis §8 row 3: a Media Playlist holding floating-point EXTINF
/// duration values must state an EXT-X-VERSION of 3 or higher. The
/// requirement is about what the playlist
/// **contains**, so a whole number of seconds must render as an integer
/// — otherwise `to_m3u8` emitted `#EXTINF:9.000,` (a floating-point
/// value) while `computed_version` reported `None`, telling a v1/v2
/// client the playlist was compatible with it and then handing it a
/// float it cannot parse.
///
/// MUTATION VERIFIED: restoring the old `format!("{v:.3}")`-first body
/// of `format_extinf` makes the `#EXTINF:9,` assertion below fail
/// (`9.000` is rendered instead). Recompiled and re-run to confirm,
/// then reverted.
#[test]
fn integral_extinf_renders_as_an_integer_and_needs_no_version() {
    // `version: 0` — no explicit floor, so the rendered tag (or its
    // absence) is exactly what the derivation asks for.
    let pl = MediaPlaylist {
        version: 0,
        ..playlist(vec![seg("s.m4s", 9.0)])
    };
    let out = pl.to_m3u8().unwrap();
    assert!(out.contains("#EXTINF:9,\n"), "{out}");
    assert!(!out.contains("9.000"), "{out}");
    assert_eq!(
        pl.computed_version(),
        None,
        "a playlist with no floating-point EXTINF trips no §8 row: {out}"
    );
    assert!(!out.contains("#EXT-X-VERSION"), "{out}");
    // ...and it still re-parses to the identical f64.
    let reparsed = MediaPlaylist::parse(&out, &test_limits()).expect("round-trip parse");
    assert_eq!(
        reparsed.segments[0].duration,
        DecimalSeconds::new(9.0).unwrap()
    );
}

/// The renderer and the §8 row-3 predicate must never disagree about
/// whether a duration is floating-point — the divergence that caused the
/// bug above. Pins the exact four values from the report, plus the
/// sub-millisecond case that diverged in the *other* direction (the
/// old integer-millisecond predicate called `4.0004` integral while
/// issue #882's precision fallback rendered it as `4.0004`).
#[test]
fn extinf_rendering_and_version_derivation_never_diverge() {
    for (duration, expected_text, expected_version) in [
        (4.0_f64, "#EXTINF:4,", None),
        (4.004, "#EXTINF:4.004,", Some(3)),
        (9.9766, "#EXTINF:9.9766,", Some(3)), // issue #882 regression guard
        (4.0004, "#EXTINF:4.0004,", Some(3)), // sub-ms: predicate used to say None
    ] {
        let pl = playlist(vec![seg("s.m4s", duration)]);
        let out = pl.to_m3u8().unwrap();
        assert!(out.contains(expected_text), "{duration}: {out}");
        assert_eq!(pl.computed_version(), expected_version, "{duration}: {out}");
        // The invariant, stated directly: a rendered decimal point and a
        // row-3 requirement are the same thing.
        assert_eq!(
            out.contains(expected_text) && expected_text.contains('.'),
            expected_version == Some(3),
            "{duration}: rendered text and §8 row 3 must agree: {out}"
        );
        // Bit-exact round-trip of the duration itself.
        let reparsed = MediaPlaylist::parse(&out, &test_limits()).expect("round-trip parse");
        assert_eq!(reparsed.segments[0].duration.get(), duration, "{out}");
    }
}

/// Regression (issue #872): durations finer than 1 ms must survive
/// rendering. `to_m3u8` used a hardcoded `{:.3}` for `#EXTINF` and
/// integer-millisecond math for every other seconds value, so real
/// content silently lost precision — Apple's BipBop playlists carry
/// `#EXTINF:9.9766` (rendered back as `9.977`) and RFC 8216bis §9.11's
/// LL-HLS example carries `DURATION=2.00004` (rendered back as `2`).
/// Found by round-tripping the real `fixtures/hls/real/` playlists; no
/// hand-made 3-decimal fixture could have surfaced it.
#[test]
fn sub_millisecond_durations_survive_rendering() {
    // #EXTINF — the value that actually failed against real Apple data.
    let pl = playlist(vec![seg("main.ts", 9.9766)]);
    let out = pl.to_m3u8().unwrap();
    assert!(
        out.contains("#EXTINF:9.9766,\n"),
        "EXTINF must not be truncated to 3 decimals:\n{out}"
    );
    assert_eq!(
        MediaPlaylist::parse(&out, &test_limits()).unwrap().segments[0].duration,
        DecimalSeconds::new(9.9766).unwrap(),
        "duration must survive a round trip bit-exactly"
    );

    // The ms-granular common case keeps its historical compact form.
    assert_eq!(format_secs(DecimalSeconds::new(0.334).unwrap()), "0.334");
    assert_eq!(format_secs(DecimalSeconds::new(1.5).unwrap()), "1.5");
    assert_eq!(format_secs(DecimalSeconds::new(6.0).unwrap()), "6");
    // ...and the sub-ms case is now lossless rather than rounded to it.
    assert_eq!(
        format_secs(DecimalSeconds::new(2.00004).unwrap()),
        "2.00004"
    );
    assert_eq!(
        format_secs(DecimalSeconds::new(4.00008).unwrap()),
        "4.00008"
    );
    assert_eq!(
        format_signed_secs(SignedDecimalSeconds::new(-10.5).unwrap()),
        "-10.5"
    );
    assert_eq!(
        format_signed_secs(SignedDecimalSeconds::new(-2.00004).unwrap()),
        "-2.00004"
    );
}

/// Audit BH-W4 (issue #1140): `f64::from_str` is far more permissive
/// than RFC 8216bis §4.2's decimal-floating-point grammar — it also
/// accepts `nan`/`inf`/`infinity`, a leading `+`, and exponent
/// notation. `#EXTINF:nan,` previously parsed `Ok` into a NaN duration.
#[test]
fn extinf_and_ll_hls_durations_reject_non_conformant_decimal_tokens() {
    for bad in ["nan", "inf", "-inf", "infinity", "1e10", "+3", "-5", ""] {
        let pl = format!("#EXTM3U\n#EXTINF:{bad},\nmain.ts\n");
        assert!(
            matches!(
                MediaPlaylist::parse(&pl, &test_limits()),
                Err(crate::error::Error::HlsParse { .. })
            ),
            "EXTINF:{bad} must be rejected"
        );
    }
    // TIME-OFFSET is the one signed field; it still rejects nan/inf/exponent.
    for bad in ["nan", "inf", "1e5"] {
        let pl = format!("#EXTM3U\n#EXT-X-TARGETDURATION:6\n#EXT-X-START:TIME-OFFSET={bad}\n");
        assert!(
            matches!(
                MediaPlaylist::parse(&pl, &test_limits()),
                Err(crate::error::Error::HlsParse { .. })
            ),
            "TIME-OFFSET={bad} must be rejected"
        );
    }
    // A conformant negative TIME-OFFSET is still accepted.
    let pl = "#EXTM3U\n#EXT-X-TARGETDURATION:6\n#EXT-X-START:TIME-OFFSET=-12.5\n";
    assert_eq!(
        MediaPlaylist::parse(pl, &test_limits())
            .unwrap()
            .start
            .unwrap()
            .time_offset,
        SignedDecimalSeconds::new(-12.5).unwrap()
    );
}

/// Coordinator follow-up to BH-W4/T12 (issue #1140): a NaN/inf/negative
/// value must never *exist* as a `DecimalSeconds` in the first place —
/// no silent renderer-side clamp, exactly the same discipline as
/// `AttrValue`. `DecimalSeconds::new` rejects it at construction, so a
/// bad value can never reach `format_secs`/`format_extinf` at all.
#[test]
fn decimal_seconds_rejects_non_finite_and_negative() {
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0] {
        assert!(
            matches!(
                DecimalSeconds::new(bad),
                Err(crate::error::Error::InvalidDecimalSeconds(..))
            ),
            "DecimalSeconds::new({bad}) must be rejected"
        );
    }
    // A finite, non-negative value round-trips through get() unchanged.
    assert_eq!(DecimalSeconds::new(6.0).unwrap().get(), 6.0);
}

/// As above, for the signed field (`TIME-OFFSET`): only NaN/inf are
/// rejected, since a negative value is legitimate there.
#[test]
fn signed_decimal_seconds_rejects_non_finite_but_allows_negative() {
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert!(
            matches!(
                SignedDecimalSeconds::new(bad),
                Err(crate::error::Error::InvalidSignedDecimalSeconds(..))
            ),
            "SignedDecimalSeconds::new({bad}) must be rejected"
        );
    }
    assert_eq!(SignedDecimalSeconds::new(-6.0).unwrap().get(), -6.0);
}

/// A whole real-shaped LL-HLS playlist built from RFC 8216bis §9.11's
/// actual sub-millisecond part/segment durations must round-trip. The
/// spec's own §9.11 fixture can't cover this (it is unparsable — its
/// `...` elision line, see `tests/it/hls_fixture_corpus.rs`), so the values
/// are exercised here instead.
#[test]
fn round_trip_rfc_9_11_sub_millisecond_part_durations() {
    let pl = MediaPlaylist {
        version: 9,
        target_duration: 4,
        segments: vec![MediaSegment {
            uri: "fileSequence271.mp4".into(),
            duration: DecimalSeconds::new(4.00008).unwrap(),
            parts: vec![
                PartSpec {
                    uri: "filePart271.0.mp4".into(),
                    duration: DecimalSeconds::new(2.00004).unwrap(),
                    independent: true,
                    ..Default::default()
                },
                PartSpec {
                    uri: "filePart271.1.mp4".into(),
                    duration: DecimalSeconds::new(0.50001).unwrap(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        }],
        low_latency: Some(LowLatencyConfig {
            part_target: Some(DecimalSeconds::new(2.00002).unwrap()),
            part_hold_back: Some(DecimalSeconds::new(6.00006).unwrap()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let text = pl.to_m3u8().unwrap();
    assert!(text.contains("#EXTINF:4.00008,"), "{text}");
    assert!(text.contains("DURATION=2.00004"), "{text}");
    assert!(text.contains("DURATION=0.50001"), "{text}");
    assert!(text.contains("PART-TARGET=2.00002"), "{text}");
    assert_eq!(
        MediaPlaylist::parse(&text, &test_limits()).expect("must parse"),
        pl,
        "sub-ms LL-HLS durations must round-trip:\n{text}"
    );
}

// --- discontinuity tag tests ---

#[test]
fn discontinuity_tag_emitted_before_extinf() {
    // seg1 is discontinuous; the tag must appear before its #EXTINF.
    let pl = playlist(vec![
        seg("s0.m4s", 5.0),
        seg_disc("s1.m4s", 5.0),
        seg("s2.m4s", 5.0),
    ]);
    let out = pl.to_m3u8().unwrap();
    assert_eq!(out.matches("#EXT-X-DISCONTINUITY\n").count(), 1);
    // The tag must immediately precede the #EXTINF for s1.
    let disc_pos = out.find("#EXT-X-DISCONTINUITY\n").unwrap();
    let extinf_pos = out.find("#EXTINF:5.000,\n#s1.m4s\n").unwrap_or_else(|| {
        // Find the position of "s1.m4s" in the output and trace back to its #EXTINF.
        let s1_pos = out.find("s1.m4s\n").unwrap();
        // The #EXTINF line starts 11 chars before "5.000,\n" — find it preceding s1.
        out[..s1_pos].rfind("#EXTINF:").unwrap()
    });
    assert!(
        disc_pos < extinf_pos,
        "#EXT-X-DISCONTINUITY must appear before #EXTINF of s1"
    );
    // The discontinuity tag must be the line immediately before #EXTINF:
    let tag_end = disc_pos + "#EXT-X-DISCONTINUITY\n".len();
    assert!(
        out[tag_end..].starts_with("#EXTINF:"),
        "#EXT-X-DISCONTINUITY must be immediately before #EXTINF, got: {:?}",
        &out[tag_end..tag_end + 20]
    );
}

#[test]
fn no_discontinuity_tag_when_all_continuous() {
    let pl = playlist(vec![
        seg("s0.m4s", 5.0),
        seg("s1.m4s", 5.0),
        seg("s2.m4s", 5.0),
    ]);
    let out = pl.to_m3u8().unwrap();
    assert!(
        !out.contains("#EXT-X-DISCONTINUITY\n"),
        "no tag when all segments are continuous"
    );
}

#[test]
fn discontinuity_sequence_emitted_when_nonzero() {
    let pl = MediaPlaylist {
        version: 3,
        target_duration: 6,
        msn: MediaSequence::new(5),
        discontinuity_sequence: 2,
        segments: vec![seg("s5.m4s", 6.0)],
        endlist: false,
        extra_tags: vec![],
        low_latency: None,
        iframes_only: false,
        open_segment: None,
        ..Default::default()
    };
    let out = pl.to_m3u8().unwrap();
    assert!(
        out.contains("#EXT-X-DISCONTINUITY-SEQUENCE:2\n"),
        "header must be present when n>0"
    );
}

#[test]
fn discontinuity_sequence_absent_when_zero() {
    let pl = playlist(vec![seg("s0.m4s", 6.0)]);
    let out = pl.to_m3u8().unwrap();
    assert!(
        !out.contains("#EXT-X-DISCONTINUITY-SEQUENCE"),
        "header must be absent when n==0"
    );
}

// --- LL-HLS render tests (issue #702: OpenSegment) ---

fn ll_config() -> LowLatencyConfig {
    LowLatencyConfig {
        part_target: Some(DecimalSeconds::new(0.5).unwrap()),
        part_hold_back: Some(DecimalSeconds::new(1.5).unwrap()),
        preload_hint_part: None,
        ..Default::default()
    }
}

#[test]
fn server_control_without_part_target_keeps_part_hold_back() {
    let pl = MediaPlaylist {
        target_duration: 4,
        low_latency: Some(LowLatencyConfig {
            part_target: None,
            part_hold_back: Some(DecimalSeconds::new(1.5).unwrap()),
            hold_back: Some(DecimalSeconds::new(12.0).unwrap()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let out = pl.to_m3u8().unwrap();
    assert!(out.contains("PART-HOLD-BACK=1.5"), "{out}");
    assert!(!out.contains("#EXT-X-PART-INF"), "{out}");
}

#[test]
fn ll_hls_renders_server_control_part_inf_and_parts() {
    let pl = MediaPlaylist {
        version: 9,
        target_duration: 4,
        msn: MediaSequence::new(0),
        discontinuity_sequence: 0,
        segments: vec![MediaSegment {
            uri: "seg-1-4.m4s".into(),
            duration: DecimalSeconds::new(4.0).unwrap(),
            discontinuous: false,
            parts: vec![PartSpec {
                uri: "part-1-1.m4s".into(),
                duration: DecimalSeconds::new(0.5).unwrap(),
                independent: true,
                ..Default::default()
            }],
            ..Default::default()
        }],
        endlist: false,
        extra_tags: vec![],
        low_latency: Some(ll_config()),
        iframes_only: false,
        open_segment: None,
        ..Default::default()
    };
    let out = pl.to_m3u8().unwrap();
    assert!(out.contains("#EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=YES"));
    assert!(out.contains("#EXT-X-PART-INF:PART-TARGET="));
    assert!(out.contains("#EXT-X-PART:DURATION=0.5,URI=\"part-1-1.m4s\""));
}

#[test]
fn open_segment_renders_parts_without_extinf() {
    let pl = MediaPlaylist {
        version: 9,
        target_duration: 4,
        msn: MediaSequence::new(0),
        discontinuity_sequence: 0,
        segments: vec![MediaSegment {
            uri: "seg-1-4.m4s".into(),
            duration: DecimalSeconds::new(4.0).unwrap(),
            discontinuous: false,
            parts: vec![],
            ..Default::default()
        }],
        endlist: false,
        extra_tags: vec![],
        low_latency: Some(ll_config()),
        iframes_only: false,
        open_segment: Some(OpenSegment::new(vec![PartSpec {
            uri: "part-1-5.0.m4s".into(),
            duration: DecimalSeconds::new(0.5).unwrap(),
            independent: true,
            ..Default::default()
        }])),
        ..Default::default()
    };
    let out = pl.to_m3u8().unwrap();
    // The open part is rendered as an #EXT-X-PART line.
    assert!(
        out.contains("#EXT-X-PART:DURATION=0.5,URI=\"part-1-5.0.m4s\",INDEPENDENT=YES"),
        "open segment's part must render:\n{out}"
    );
    // The closed segment is still rendered with its #EXTINF (a whole
    // 4.0 s renders as the integer `4` — see
    // `integral_extinf_renders_as_an_integer_and_needs_no_version`).
    assert!(out.contains("#EXTINF:4,\n"), "{out}");
    assert!(out.contains("seg-1-4.m4s"));
    // The open part's URI never appears on an #EXTINF/plain-URI line — only
    // inside its #EXT-X-PART line (there is no #EXTINF for an open segment).
    assert!(
        !out.contains("#EXTINF:0.500,\npart-1-5.0.m4s"),
        "open segment must not be rendered as a closed #EXTINF segment:\n{out}"
    );
    // Exact count: only 1 closed segment, so exactly 1 #EXTINF occurrence.
    assert_eq!(
        out.matches("#EXTINF:").count(),
        1,
        "only closed segments should have #EXTINF lines; open segment must not:\n{out}"
    );
    let lines: Vec<&str> = out.lines().collect();
    for (i, line) in lines.iter().enumerate() {
        if *line == "part-1-5.0.m4s" {
            panic!("open part URI must not appear on its own URI line: {out}");
        }
        if line.starts_with("#EXTINF") && i + 1 < lines.len() {
            assert_ne!(
                lines[i + 1],
                "part-1-5.0.m4s",
                "open part URI must not follow an #EXTINF line:\n{out}"
            );
        }
    }
}

/// Audit BH-O3 (#1111): the open segment's EXT-X-MAP is rendered only
/// with low-latency on, so it must not raise the computed version
/// (EXT-X-MAP needs >= 6) when LL is off.
#[test]
fn open_segment_map_does_not_count_toward_version_without_low_latency() {
    let mut open = OpenSegment::new(vec![PartSpec {
        uri: "part-1-5.0.m4s".into(),
        duration: DecimalSeconds::new(0.5).unwrap(),
        independent: true,
        ..Default::default()
    }]);
    open.map = Some(SharedMap::new(MapTag {
        uri: "init.mp4".into(),
        byte_range: None,
        extra_attrs: Vec::new(),
    }));
    let mut pl = MediaPlaylist {
        target_duration: 4,
        segments: vec![seg("seg-1-4.m4s", 4.0)],
        open_segment: Some(open),
        ..Default::default()
    };
    assert_eq!(
        pl.computed_version(),
        None,
        "map not rendered, no version row"
    );
    pl.low_latency = Some(ll_config());
    assert!(pl.computed_version() >= Some(6));
}

#[test]
fn open_segment_not_rendered_without_low_latency() {
    let pl = MediaPlaylist {
        version: 9,
        target_duration: 4,
        msn: MediaSequence::new(0),
        discontinuity_sequence: 0,
        segments: vec![seg("seg-1-4.m4s", 4.0)],
        endlist: false,
        extra_tags: vec![],
        low_latency: None,
        iframes_only: false,
        open_segment: Some(OpenSegment::new(vec![PartSpec {
            uri: "part-1-5.0.m4s".into(),
            duration: DecimalSeconds::new(0.5).unwrap(),
            independent: true,
            ..Default::default()
        }])),
        ..Default::default()
    };
    let out = pl.to_m3u8().unwrap();
    assert!(
        !out.contains("part-1-5.0.m4s"),
        "open segment parts must not render without low_latency:\n{out}"
    );
    assert!(!out.contains("#EXT-X-PART:"));
}

/// Issue #3931: one segment carrying a pre-tag, a discontinuity and a PDT
/// must emit its tag lines in the same order whether it is rendered as
/// the last closed segment or as the open (live-edge) segment. A torn
/// record therefore re-renders byte-identically once it closes.
#[test]
fn open_and_closed_segment_render_tags_in_the_same_order() {
    let pdt = ProgramDateTime::parse("2024-01-01T00:00:00.000Z").unwrap();
    const PRE_TAG: &str =
        "#EXT-X-DATERANGE:ID=\"ad-1\",START-DATE=\"2024-01-01T00:00:00.000Z\",DURATION=15.0";
    let expected = vec![
        PRE_TAG.to_string(),
        "#EXT-X-DISCONTINUITY".to_string(),
        "#EXT-X-PROGRAM-DATE-TIME:2024-01-01T00:00:00.000Z".to_string(),
    ];
    let tag_lines = |text: &str| -> Vec<String> {
        text.lines()
            .filter(|line| {
                line.starts_with("#EXT-X-DATERANGE:")
                    || *line == "#EXT-X-DISCONTINUITY"
                    || line.starts_with("#EXT-X-PROGRAM-DATE-TIME:")
            })
            .map(str::to_string)
            .collect()
    };

    let closed = MediaPlaylist {
        target_duration: 4,
        segments: vec![
            seg("seg-0.m4s", 4.0),
            MediaSegment {
                uri: "seg-1.m4s".into(),
                duration: DecimalSeconds::new(4.0).unwrap(),
                discontinuous: true,
                program_date_time: Some(pdt),
                pre_tags: vec![PRE_TAG.into()],
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let closed_text = closed.render_segment(1).unwrap();
    assert_eq!(
        tag_lines(&closed_text),
        expected,
        "closed segment record tag order:\n{closed_text}"
    );

    let mut open = OpenSegment::new(vec![]);
    open.pre_tags = vec![PRE_TAG.into()];
    open.discontinuous = true;
    open.program_date_time = Some(pdt);
    let live = MediaPlaylist {
        target_duration: 4,
        segments: vec![seg("seg-0.m4s", 4.0)],
        open_segment: Some(open),
        ..Default::default()
    };
    let open_text = live.render_endlist().unwrap();
    assert_eq!(
        tag_lines(&open_text),
        expected,
        "open segment tag order must match the closed record:\n{open_text}"
    );
}

/// Issue #3931: an open segment carrying a pre-tag, a discontinuity and a
/// PDT parses back to the same bytes, so a torn record whose tag lines
/// landed in the closed-segment order does not reorder on re-render.
#[test]
fn open_segment_with_pre_tag_discontinuity_and_pdt_round_trips_bytes() {
    let text = "#EXTM3U\n\
#EXT-X-VERSION:9\n\
#EXT-X-TARGETDURATION:4\n\
#EXT-X-MEDIA-SEQUENCE:0\n\
#EXTINF:4,\n\
seg-0.m4s\n\
#EXT-X-DATERANGE:ID=\"ad-1\",START-DATE=\"2024-01-01T00:00:00.000Z\",DURATION=15.0\n\
#EXT-X-DISCONTINUITY\n\
#EXT-X-PROGRAM-DATE-TIME:2024-01-01T00:00:04.000Z\n";
    let pl = MediaPlaylist::parse(text, &test_limits()).expect("parse must succeed");
    assert!(
        pl.open_segment
            .as_ref()
            .is_some_and(|o| !o.pre_tags.is_empty() && o.discontinuous),
        "the trailing tags must land on the open segment"
    );
    assert_eq!(
        pl.to_m3u8().unwrap(),
        text,
        "open-segment tag order must survive parse -> render"
    );
}

/// Issue #3931: a tag before the open segment's first part and one
/// between two parts each keep their wire position, so a key rotation
/// applies only to the parts after it and the playlist re-renders
/// byte-identically.
#[test]
fn open_segment_tags_before_and_between_parts_round_trip_bytes() {
    const KEY_A: &str = "#EXT-X-KEY:METHOD=AES-128,URI=\"a.key\"";
    const KEY_B: &str = "#EXT-X-KEY:METHOD=AES-128,URI=\"b.key\"";
    let text = "#EXTM3U\n\
#EXT-X-VERSION:9\n\
#EXT-X-TARGETDURATION:4\n\
#EXT-X-MEDIA-SEQUENCE:0\n\
#EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=NO\n\
#EXTINF:4,\n\
seg-0.m4s\n\
#EXT-X-KEY:METHOD=AES-128,URI=\"a.key\"\n\
#EXT-X-PART:DURATION=1,URI=\"s1.0.m4s\"\n\
#EXT-X-KEY:METHOD=AES-128,URI=\"b.key\"\n\
#EXT-X-PART:DURATION=1,URI=\"s1.1.m4s\"\n";
    let pl = MediaPlaylist::parse(text, &test_limits()).expect("parse must succeed");
    let open = pl.open_segment.as_ref().expect("open segment expected");
    assert_eq!(open.pre_tags, vec![KEY_A.to_string(), KEY_B.to_string()]);
    assert_eq!(
        open.trailing_tags,
        vec![OpenTag {
            pre_tag_index: 1,
            parts_before: 1,
        }],
        "a tag after the first part keeps its position"
    );
    assert_eq!(
        pl.to_m3u8().unwrap(),
        text,
        "tags before and between parts must survive parse -> render"
    );
}

#[test]
fn preload_hint_rendered_from_low_latency() {
    let mut ll = ll_config();
    ll.preload_hint_part = Some("part-1-5.1.m4s".into());
    let pl = MediaPlaylist {
        version: 9,
        target_duration: 4,
        msn: MediaSequence::new(0),
        discontinuity_sequence: 0,
        segments: vec![seg("seg-1-4.m4s", 4.0)],
        endlist: false,
        extra_tags: vec![],
        low_latency: Some(ll),
        iframes_only: false,
        open_segment: None,
        ..Default::default()
    };
    let out = pl.to_m3u8().unwrap();
    assert!(out.contains("#EXT-X-PRELOAD-HINT:TYPE=PART,URI=\"part-1-5.1.m4s\""));
}

#[test]
fn open_segment_parts_precede_preload_hint() {
    let mut ll = ll_config();
    ll.preload_hint_part = Some("part-1-5.1.m4s".into());
    let pl = MediaPlaylist {
        version: 9,
        target_duration: 4,
        msn: MediaSequence::new(0),
        discontinuity_sequence: 0,
        segments: vec![MediaSegment {
            uri: "seg-1-4.m4s".into(),
            duration: DecimalSeconds::new(4.0).unwrap(),
            discontinuous: false,
            parts: vec![],
            ..Default::default()
        }],
        endlist: false,
        extra_tags: vec![],
        low_latency: Some(ll),
        iframes_only: false,
        open_segment: Some(OpenSegment::new(vec![PartSpec {
            uri: "part-1-5.0.m4s".into(),
            duration: DecimalSeconds::new(0.5).unwrap(),
            independent: true,
            ..Default::default()
        }])),
        ..Default::default()
    };
    let out = pl.to_m3u8().unwrap();
    // Both the open-segment part and preload-hint must be present.
    assert!(
        out.contains("#EXT-X-PART:DURATION=0.5,URI=\"part-1-5.0.m4s\",INDEPENDENT=YES"),
        "open-segment part must be present:\n{out}"
    );
    assert!(
        out.contains("#EXT-X-PRELOAD-HINT:TYPE=PART,URI=\"part-1-5.1.m4s\""),
        "preload-hint must be present:\n{out}"
    );
    // The open-segment #EXT-X-PART line must appear BEFORE the #EXT-X-PRELOAD-HINT line.
    let part_pos = out
        .find("#EXT-X-PART:DURATION=0.5,URI=\"part-1-5.0.m4s\",INDEPENDENT=YES")
        .expect("open-segment part line not found");
    let preload_pos = out
        .find("#EXT-X-PRELOAD-HINT:TYPE=PART,URI=\"part-1-5.1.m4s\"")
        .expect("preload-hint line not found");
    assert!(
        part_pos < preload_pos,
        "open-segment #EXT-X-PART must precede #EXT-X-PRELOAD-HINT:\npart at {}, preload at {}\noutput:\n{out}",
        part_pos,
        preload_pos
    );
}

/// Issue #717 slice 5 follow-up fix: `#EXT-X-MAP` applies "until the
/// next `EXT-X-MAP` tag or the end of the Playlist" (RFC 8216bis
/// §4.4.4.5) — including to the *open* (never-yet-closed) segment, even
/// when NO segment has closed yet (the very first segment of a
/// freshly-tuned-into live stream). Before this fix, `OpenSegment`
/// carried no `map` field at all, so a client parsing a playlist with
/// only an open segment had no way to learn the init segment's URI
/// until that segment's first *closed* appearance — needlessly
/// delaying every part's playback until then.
#[test]
fn open_segment_inherits_map_when_no_segment_has_closed_yet() {
    let text = "#EXTM3U\n\
#EXT-X-VERSION:9\n\
#EXT-X-TARGETDURATION:4\n\
#EXT-X-MEDIA-SEQUENCE:1\n\
#EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=YES,PART-HOLD-BACK=1.5\n\
#EXT-X-PART-INF:PART-TARGET=0.5\n\
#EXT-X-MAP:URI=\"init-1.mp4\"\n\
#EXT-X-PART:DURATION=0.5,URI=\"part-1-1.0.m4s\",INDEPENDENT=YES\n\
#EXT-X-PRELOAD-HINT:TYPE=PART,URI=\"part-1-1.1.m4s\"\n";
    let pl = MediaPlaylist::parse(text, &test_limits()).expect("must parse");
    assert!(pl.segments.is_empty(), "no segment has closed yet");
    let open = pl.open_segment.as_ref().expect("one open segment");
    assert_eq!(
        open.map,
        Some(SharedMap::new(MapTag {
            uri: "init-1.mp4".into(),
            byte_range: None,
            extra_attrs: Vec::new(),
        })),
        "the open segment must inherit the EXT-X-MAP that precedes it, \
         even though no segment has closed yet"
    );
}

/// Round trip the same no-closed-segments-yet shape through
/// `to_m3u8`/`parse`, proving the renderer emits the `#EXT-X-MAP` line
/// for a bare open segment (not just for closed ones).
#[test]
fn round_trip_open_segment_only_with_map() {
    let pl = MediaPlaylist {
        version: 9,
        target_duration: 4,
        msn: MediaSequence::new(1),
        discontinuity_sequence: 0,
        segments: vec![],
        open_segment: Some(
            OpenSegment::new(vec![PartSpec {
                uri: "part-1-1.0.m4s".into(),
                duration: DecimalSeconds::new(0.5).unwrap(),
                independent: true,
                ..Default::default()
            }])
            .with_map(MapTag {
                uri: "init-1.mp4".into(),
                byte_range: None,
                extra_attrs: Vec::new(),
            }),
        ),
        endlist: false,
        extra_tags: vec![],
        low_latency: Some(ll_config()),
        iframes_only: false,
        ..Default::default()
    };
    let text = pl.to_m3u8().unwrap();
    assert!(
        text.contains("#EXT-X-MAP:URI=\"init-1.mp4\""),
        "renderer must emit EXT-X-MAP for a bare open segment:\n{text}"
    );
    let parsed = MediaPlaylist::parse(&text, &test_limits()).expect("parse must succeed");
    assert_eq!(parsed, pl, "round trip must be lossless:\n{text}");
}

// --- parsing (issue #717 slice 1): round-trip + real-world-sample tests ---

fn ll_config_full() -> LowLatencyConfig {
    LowLatencyConfig {
        part_target: Some(DecimalSeconds::new(0.5).unwrap()),
        part_hold_back: Some(DecimalSeconds::new(1.5).unwrap()), // already at the 3x floor: idempotent through render.
        preload_hint_part: Some("part-9.2.m4s".into()),
        preload_hint_type: PreloadHintType::Part,
        preload_hint_byte_range_start: Some(0),
        preload_hint_byte_range_length: Some(1000),
        can_skip_until: Some(DecimalSeconds::new(24.0).unwrap()),
        can_block_reload: true,
        hold_back: None,
        can_skip_dateranges: false,
        ..Default::default()
    }
}

#[test]
fn round_trip_live_ll_playlist_with_parts_preload_and_server_control() {
    let map = MapTag {
        uri: "init.mp4".into(),
        byte_range: Some(SubRange {
            length: 800,
            offset: Some(0),
        }),
        extra_attrs: Vec::new(),
    };
    let pl = MediaPlaylist {
        version: 9,
        target_duration: 4,
        msn: MediaSequence::new(100),
        discontinuity_sequence: 0,
        segments: vec![MediaSegment {
            uri: "seg-9.m4s".into(),
            duration: DecimalSeconds::new(4.0).unwrap(),
            discontinuous: false,
            parts: vec![
                PartSpec {
                    uri: "part-9.0.m4s".into(),
                    duration: DecimalSeconds::new(0.5).unwrap(),
                    independent: true,
                    byte_range: None,
                    gap: false,
                    ..Default::default()
                },
                PartSpec {
                    uri: "part-9.1.m4s".into(),
                    duration: DecimalSeconds::new(0.5).unwrap(),
                    independent: false,
                    byte_range: Some(SubRange {
                        length: 500,
                        offset: Some(1000),
                    }),
                    gap: false,
                    ..Default::default()
                },
            ],
            byte_range: None,
            map: Some(map.clone().into()),
            ..Default::default()
        }],
        // `#EXT-X-MAP` applies "until the next EXT-X-MAP or the end of
        // the Playlist" (RFC 8216bis §4.4.4.5) — the open segment is
        // still governed by the same map as the preceding closed
        // segment (no new `#EXT-X-MAP` appears between them), so it
        // must carry it too for a lossless round trip.
        open_segment: Some(
            OpenSegment::new(vec![PartSpec {
                uri: "part-10.0.m4s".into(),
                duration: DecimalSeconds::new(0.5).unwrap(),
                independent: true,
                byte_range: None,
                gap: true,
                extra_attrs: Vec::new(),
            }])
            .with_map(map.clone()),
        ),
        endlist: false,
        extra_tags: vec![],
        low_latency: Some(ll_config_full()),
        iframes_only: false,
        rendition_reports: vec![RenditionReport {
            uri: "../audio/playlist.m3u8".into(),
            last_msn: MediaSequence::new(100),
            last_part: Some(PartIndex::new(1)),
            extra_attrs: Vec::new(),
        }],
        skip: None,
        ..Default::default()
    };
    let text = pl.to_m3u8().unwrap();
    let parsed = MediaPlaylist::parse(&text, &test_limits()).expect("parse must succeed");
    assert_eq!(parsed, pl, "round trip must be lossless:\n{text}");
}

#[test]
fn round_trip_vod_playlist_with_byteranges_map_and_endlist() {
    let map = MapTag {
        uri: "init.mp4".into(),
        byte_range: None,
        extra_attrs: Vec::new(),
    };
    let pl = MediaPlaylist {
        version: 6,
        target_duration: 10,
        msn: MediaSequence::new(0),
        discontinuity_sequence: 0,
        segments: vec![
            MediaSegment {
                uri: "media.ts".into(),
                duration: DecimalSeconds::new(10.0).unwrap(),
                discontinuous: false,
                parts: vec![],
                byte_range: Some(SubRange {
                    length: 500_000,
                    offset: Some(0),
                }),
                map: Some(map.clone().into()),
                ..Default::default()
            },
            MediaSegment {
                uri: "media.ts".into(),
                duration: DecimalSeconds::new(10.0).unwrap(),
                discontinuous: false,
                parts: vec![],
                // No offset: continues immediately after the previous
                // sub-range of the same resource (RFC 8216bis §4.4.4.2).
                byte_range: Some(SubRange {
                    length: 500_000,
                    offset: None,
                }),
                // Same map as the previous segment — to_m3u8 must dedup
                // (emit the tag only once) and parse must carry it forward.
                map: Some(map.clone().into()),
                pre_tags: vec![
                    "#EXT-X-DATERANGE:ID=\"ad-1\",START-DATE=\"2024-01-01T00:00:00.000Z\",DURATION=15.0"
                        .into(),
                ],
                ..Default::default()
            },
        ],
        open_segment: None,
        endlist: true,
        low_latency: None,
        iframes_only: false,
        rendition_reports: vec![],
        skip: None,
        ..Default::default()
    };
    let text = pl.to_m3u8().unwrap();
    // The map is only emitted once (dedup), not once per segment.
    assert_eq!(
        text.matches("#EXT-X-MAP:").count(),
        1,
        "identical map on consecutive segments must render once:\n{text}"
    );
    let parsed = MediaPlaylist::parse(&text, &test_limits()).expect("parse must succeed");
    assert_eq!(parsed, pl, "round trip must be lossless:\n{text}");
}

/// Round-trips the remaining new §4.4.2/§4.4.3.5/§4.4.4.7/§4.4.4.8 tags
/// that live on [`MediaPlaylist`] (issue #872): INDEPENDENT-SEGMENTS,
/// START, DEFINE (IMPORT form — only valid in a Media Playlist),
/// PLAYLIST-TYPE, GAP, and BITRATE (carry-forward + dedup, like MAP).
#[test]
fn round_trip_media_playlist_with_new_872_tags() {
    let pl = MediaPlaylist {
        version: 6,
        target_duration: 10,
        msn: MediaSequence::new(0),
        discontinuity_sequence: 0,
        independent_segments: true,
        start: Some(StartPoint {
            time_offset: SignedDecimalSeconds::new(5.5).unwrap(),
            precise: false,
            extra_attrs: Vec::new(),
        }),
        defines: vec![Define::Import {
            name: "base".into(),
            extra_attrs: Vec::new(),
        }],
        playlist_type: Some(PlaylistType::Vod),
        segments: vec![
            MediaSegment {
                uri: "seg0.ts".into(),
                duration: DecimalSeconds::new(10.0).unwrap(),
                bitrate: Some(2000),
                ..Default::default()
            },
            MediaSegment {
                uri: "seg1.ts".into(),
                duration: DecimalSeconds::new(10.0).unwrap(),
                gap: true,
                bitrate: Some(2000),
                ..Default::default()
            },
            MediaSegment {
                uri: "seg2.ts".into(),
                duration: DecimalSeconds::new(10.0).unwrap(),
                bitrate: Some(1800),
                ..Default::default()
            },
        ],
        endlist: true,
        ..Default::default()
    };
    let text = pl.to_m3u8().unwrap();
    assert!(text.contains("#EXT-X-INDEPENDENT-SEGMENTS\n"));
    assert!(text.contains("#EXT-X-DEFINE:IMPORT=\"base\"\n"));
    assert!(text.contains("#EXT-X-START:TIME-OFFSET=5.5\n"));
    assert!(
        !text.contains("PRECISE"),
        "PRECISE=NO must be omitted:\n{text}"
    );
    assert!(text.contains("#EXT-X-PLAYLIST-TYPE:VOD\n"));
    assert!(text.contains("#EXT-X-GAP\n"));
    // BITRATE carries forward + dedups: 2000 (seg0), unchanged for seg1
    // (no re-emit), then 1800 for seg2 — exactly 2 EXT-X-BITRATE lines.
    assert_eq!(
        text.matches("#EXT-X-BITRATE:").count(),
        2,
        "unchanged bitrate must not re-emit:\n{text}"
    );
    assert!(text.contains("#EXT-X-BITRATE:2000\n"));
    assert!(text.contains("#EXT-X-BITRATE:1800\n"));
    let parsed = MediaPlaylist::parse(&text, &test_limits()).expect("parse must succeed");
    assert_eq!(parsed, pl, "round trip must be lossless:\n{text}");
}

/// `#EXT-X-PLAYLIST-TYPE` with an unrecognized value must error rather
/// than silently default (issue #872): unlike some other attributes,
/// there is no spec-sanctioned fallback for a garbage mutability token.
#[test]
fn parse_rejects_unrecognized_playlist_type() {
    let text = "#EXTM3U\n\
#EXT-X-VERSION:3\n\
#EXT-X-TARGETDURATION:6\n\
#EXT-X-PLAYLIST-TYPE:LIVE\n\
#EXTINF:6.000,\n\
s0.m4s\n";
    let err = MediaPlaylist::parse(text, &test_limits())
        .expect_err("unrecognized PLAYLIST-TYPE must error");
    assert!(matches!(err, Error::HlsParse { .. }));
}

/// `#EXT-X-DEFINE` with zero or more than one of NAME/IMPORT/QUERYPARAM
/// must error (RFC 8216bis §4.4.2.3, issue #872).
#[test]
fn parse_rejects_define_with_wrong_attribute_count() {
    let none = "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-DEFINE:VALUE=\"x\"\n\
#EXT-X-TARGETDURATION:6\n#EXTINF:6.000,\ns0.m4s\n";
    let err = MediaPlaylist::parse(none, &test_limits())
        .expect_err("DEFINE with none of the three must error");
    assert!(matches!(err, Error::HlsParse { .. }));

    let both = "#EXTM3U\n#EXT-X-VERSION:3\n\
#EXT-X-DEFINE:NAME=\"a\",VALUE=\"1\",IMPORT=\"b\"\n\
#EXT-X-TARGETDURATION:6\n#EXTINF:6.000,\ns0.m4s\n";
    let err = MediaPlaylist::parse(both, &test_limits())
        .expect_err("DEFINE with two of the three must error");
    assert!(matches!(err, Error::HlsParse { .. }));
}

/// `#EXT-X-SESSION-DATA` requires exactly one of VALUE/URI (issue #872).
#[test]
fn parse_rejects_session_data_with_wrong_content_count() {
    let neither = "#EXTM3U\n#EXT-X-SESSION-DATA:DATA-ID=\"x\"\n";
    let err = MasterPlaylist::parse(neither, &test_limits())
        .expect_err("SESSION-DATA with neither VALUE nor URI must error");
    assert!(matches!(err, Error::HlsParse { .. }));

    let both = "#EXTM3U\n#EXT-X-SESSION-DATA:DATA-ID=\"x\",VALUE=\"v\",URI=\"u\"\n";
    let err = MasterPlaylist::parse(both, &test_limits())
        .expect_err("SESSION-DATA with both VALUE and URI must error");
    assert!(matches!(err, Error::HlsParse { .. }));
}

/// `#EXT-X-SESSION-KEY`'s `IV` must be exactly 32 hex digits (issue #872).
#[test]
fn parse_rejects_malformed_session_key_iv() {
    let text = "#EXTM3U\n\
#EXT-X-SESSION-KEY:METHOD=AES-128,URI=\"k\",IV=0xnotahexvalue\n";
    let err = MasterPlaylist::parse(text, &test_limits()).expect_err("malformed IV must error");
    assert!(matches!(err, Error::InvalidIv { value } if value == "0xnotahexvalue"));
}

#[test]
fn round_trip_multivariant_playlist() {
    let pl = MasterPlaylist {
        version: 7,
        media: vec![],
        variants: vec![
            Variant {
                bandwidth: 300_000,
                average_bandwidth: None,
                frame_rate: None,
                codecs: Some("avc1.64001e,mp4a.40.2".into()),
                resolution: Some((640, 360)),
                uri: "v300/index.m3u8".into(),
                ..Default::default()
            },
            Variant {
                bandwidth: 800_000,
                average_bandwidth: None,
                frame_rate: None,
                codecs: Some("avc1.640028,mp4a.40.2".into()),
                resolution: Some((1280, 720)),
                uri: "v800/index.m3u8".into(),
                ..Default::default()
            },
        ],
        iframe_variants: vec![IFrameVariant {
            bandwidth: 50_000,
            average_bandwidth: None,
            codecs: Some("avc1.64001e".into()),
            resolution: Some((640, 360)),
            uri: "v300/iframe.m3u8".into(),
            extra_attrs: Vec::new(),
        }],
        ..Default::default()
    };
    let text = pl.to_m3u8().unwrap();
    let parsed = MasterPlaylist::parse(&text, &test_limits()).expect("parse must succeed");
    assert_eq!(parsed, pl, "round trip must be lossless:\n{text}");
}

/// Round-trips all 6 new §4.4.2/§4.4.6 Multivariant Playlist tags
/// together (issue #872): INDEPENDENT-SEGMENTS, START, DEFINE (NAME/
/// VALUE + QUERYPARAM forms), SESSION-DATA (VALUE + URI/FORMAT forms),
/// SESSION-KEY, CONTENT-STEERING.
#[test]
fn round_trip_multivariant_playlist_with_new_872_tags() {
    // version 11 is not arbitrary: the QUERYPARAM `EXT-X-DEFINE` below
    // triggers §8 row 11, so `computed_version()` derives 11 and
    // `to_m3u8` renders it. Setting the floor to anything lower would
    // still render 11 (issue #880's floor semantics: raised, never
    // lowered), which would then re-parse to 11 and break the identity
    // round trip below — so the floor must match the derived minimum.
    let pl = MasterPlaylist {
        version: 11,
        independent_segments: true,
        start: Some(StartPoint {
            time_offset: SignedDecimalSeconds::new(-10.5).unwrap(),
            precise: true,
            extra_attrs: Vec::new(),
        }),
        defines: vec![
            Define::Name {
                name: "base".into(),
                value: "https://cdn.example.com/video12".into(),
                extra_attrs: Vec::new(),
            },
            Define::QueryParam {
                name: "token".into(),
                extra_attrs: Vec::new(),
            },
        ],
        session_data: vec![
            SessionData {
                data_id: "com.example.lyrics".into(),
                content: SessionDataContent::Uri {
                    uri: "lyrics.json".into(),
                    format: SessionDataFormat::Json,
                },
                language: None,
                extra_attrs: Vec::new(),
            },
            SessionData {
                data_id: "com.example.title".into(),
                content: SessionDataContent::Value("This is an example".into()),
                language: Some("en".into()),
                extra_attrs: Vec::new(),
            },
        ],
        session_keys: vec![
            SessionKey {
                method: EncryptionMethod::Aes128,
                uri: Some("https://priv.example.com/key.php?r=52".into()),
                iv: None,
                keyformat: Some("identity".into()),
                keyformatversions: Some("1".into()),
                extra_attrs: Vec::new(),
            },
            SessionKey {
                method: EncryptionMethod::SampleAesCtr,
                uri: Some("skd://key2".into()),
                iv: Some([
                    0x9c, 0x7d, 0xb8, 0x77, 0x85, 0x70, 0xd0, 0x5c, 0x3a, 0x5e, 0x3d, 0x2c, 0x8a,
                    0xe5, 0x5e, 0x46,
                ]),
                keyformat: None,
                keyformatversions: None,
                extra_attrs: Vec::new(),
            },
        ],
        content_steering: Some(ContentSteering {
            server_uri: "/steering?video=00012".into(),
            pathway_id: Some("CDN-A".into()),
            extra_attrs: Vec::new(),
        }),
        media: vec![],
        variants: vec![Variant {
            bandwidth: 1_280_000,
            average_bandwidth: None,
            frame_rate: None,
            codecs: Some("avc1.64001e,mp4a.40.2".into()),
            resolution: Some((640, 360)),
            uri: "low/index.m3u8".into(),
            audio: None,
            video: None,
            subtitles: None,
            closed_captions: None,
            extra_attrs: Vec::new(),
        }],
        iframe_variants: vec![],
        extra_tags: vec![],
    };
    assert_eq!(
        pl.computed_version(),
        Some(11),
        "EXT-X-DEFINE with QUERYPARAM must derive §8 row 11 from the \
         typed `defines` field (issue #872 + #880 integration)"
    );
    let text = pl.to_m3u8().unwrap();
    assert!(text.contains("#EXT-X-INDEPENDENT-SEGMENTS\n"));
    assert!(text.contains("#EXT-X-START:TIME-OFFSET=-10.5,PRECISE=YES\n"));
    assert!(
        text.contains("#EXT-X-DEFINE:NAME=\"base\",VALUE=\"https://cdn.example.com/video12\"\n")
    );
    assert!(text.contains("#EXT-X-DEFINE:QUERYPARAM=\"token\"\n"));
    assert!(
        text.contains("#EXT-X-SESSION-DATA:DATA-ID=\"com.example.lyrics\",URI=\"lyrics.json\"\n")
    );
    assert!(text.contains(
        "#EXT-X-SESSION-KEY:METHOD=SAMPLE-AES-CTR,URI=\"skd://key2\",IV=0x9C7DB8778570D05C3A5E3D2C8AE55E46\n"
    ));
    assert!(text.contains(
        "#EXT-X-CONTENT-STEERING:SERVER-URI=\"/steering?video=00012\",PATHWAY-ID=\"CDN-A\"\n"
    ));
    let parsed = MasterPlaylist::parse(&text, &test_limits()).expect("parse must succeed");
    assert_eq!(parsed, pl, "round trip must be lossless:\n{text}");
}

/// Real-world sample: RFC 8216bis §9.11 "Low-Latency Playlist" appendix
/// example, verbatim for the segment/part/discontinuity/preload-hint/
/// rendition-report lines (only the elided `...` header lines were filled
/// in with plausible values, since the spec elides them for brevity).
#[test]
fn real_world_sample_ll_playlist_from_rfc8216bis_appendix() {
    let text = "\
#EXTM3U
#EXT-X-VERSION:9
#EXT-X-TARGETDURATION:4
#EXT-X-MEDIA-SEQUENCE:266
#EXT-X-PART-INF:PART-TARGET=2.00002
#EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=YES,PART-HOLD-BACK=6.00006
#EXTINF:4.00008,
fileSequence268.mp4
#EXTINF:4.00008,
fileSequence269.mp4
#EXTINF:4.00008,
fileSequence270.mp4
#EXT-X-PART:DURATION=2.00004,INDEPENDENT=YES,URI=\"filePart271.0.mp4\"
#EXT-X-PART:DURATION=2.00004,URI=\"filePart271.1.mp4\"
#EXTINF:4.00008,
fileSequence271.mp4
#EXT-X-PART:DURATION=2.00004,INDEPENDENT=YES,URI=\"filePart272.0.mp4\"
#EXT-X-PART:DURATION=0.50001,URI=\"filePart272.1.mp4\"
#EXTINF:2.50005,
fileSequence272.mp4
#EXT-X-DISCONTINUITY
#EXT-X-PART:DURATION=2.00004,INDEPENDENT=YES,URI=\"midRoll273.0.mp4\"
#EXT-X-PART:DURATION=2.00004,URI=\"midRoll273.1.mp4\"
#EXTINF:4.00008,
midRoll273.mp4
#EXT-X-PART:DURATION=2.00004,INDEPENDENT=YES,URI=\"midRoll274.0.mp4\"
#EXT-X-PRELOAD-HINT:TYPE=PART,URI=\"midRoll274.1.mp4\"
#EXT-X-RENDITION-REPORT:URI=\"/1M/LL-HLS.m3u8\",LAST-MSN=274,LAST-PART=1
";
    let pl = MediaPlaylist::parse(text, &test_limits()).expect("real-world LL sample must parse");
    assert_eq!(pl.version, 9);
    assert_eq!(pl.target_duration, 4);
    assert_eq!(pl.msn, MediaSequence::new(266));
    // 5 closed segments: 268, 269, 270, 271, 272 + the discontinuous
    // midRoll273 = 6; midRoll274 has parts but never closes with an
    // EXTINF/URI, so it becomes the open (in-progress) segment.
    assert_eq!(pl.segments.len(), 6, "{:?}", pl.segments);
    assert_eq!(pl.segments[4].uri, "fileSequence272.mp4");
    assert_eq!(pl.segments[4].parts.len(), 2);
    assert!(pl.segments[4].parts[0].independent);
    assert!(!pl.segments[4].parts[1].independent);
    assert_eq!(pl.segments[5].uri, "midRoll273.mp4");
    assert!(
        pl.segments[5].discontinuous,
        "midRoll273 follows #EXT-X-DISCONTINUITY"
    );
    let open = pl.open_segment.as_ref().expect("midRoll274 is open");
    assert_eq!(open.parts.len(), 1);
    assert_eq!(open.parts[0].uri, "midRoll274.0.mp4");
    let ll = pl.low_latency.as_ref().expect("LL config must be present");
    assert_eq!(ll.preload_hint_part.as_deref(), Some("midRoll274.1.mp4"));
    assert!(
        ll.can_block_reload,
        "CAN-BLOCK-RELOAD=YES in the fixture must parse to true"
    );
    assert_eq!(pl.rendition_reports.len(), 1);
    assert_eq!(pl.rendition_reports[0].uri, "/1M/LL-HLS.m3u8");
    assert_eq!(pl.rendition_reports[0].last_msn, MediaSequence::new(274));
    assert_eq!(pl.rendition_reports[0].last_part, Some(PartIndex::new(1)));
}

/// Real-world-shaped sample: a Playlist Delta Update (`#EXT-X-SKIP`),
/// hand-written per RFC 8216bis §4.4.5.2's confirmed attribute grammar
/// (no full numeric example is given in the spec appendix for this tag).
#[test]
fn real_world_sample_delta_update_with_skip() {
    let text = "#EXTM3U\n\
#EXT-X-VERSION:9\n\
#EXT-X-TARGETDURATION:4\n\
#EXT-X-MEDIA-SEQUENCE:1000\n\
#EXT-X-PART-INF:PART-TARGET=0.5\n\
#EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=YES,CAN-SKIP-UNTIL=24.0,PART-HOLD-BACK=1.5\n\
#EXT-X-SKIP:SKIPPED-SEGMENTS=996,RECENTLY-REMOVED-DATERANGES=\"ad-1\tad-2\"\n\
#EXTINF:4.00000,\n\
fileSequence1996.mp4\n\
#EXTINF:4.00000,\n\
fileSequence1997.mp4\n";
    let pl = MediaPlaylist::parse(text, &test_limits()).expect("delta update sample must parse");
    assert_eq!(pl.msn, MediaSequence::new(1000));
    assert_eq!(pl.segments.len(), 2);
    assert_eq!(pl.segments[0].uri, "fileSequence1996.mp4");
    let skip = pl.skip.as_ref().expect("EXT-X-SKIP must be captured");
    assert_eq!(skip.skipped_segments, 996);
    assert_eq!(skip.recently_removed_daterange_ids, vec!["ad-1", "ad-2"]);
    let ll = pl.low_latency.as_ref().expect("LL config must be present");
    assert_eq!(ll.can_skip_until, Some(DecimalSeconds::new(24.0).unwrap()));
    assert!(!pl.endlist);
}

/// Audit T12: a RECENTLY-REMOVED-DATERANGES id with `"`, CR, LF or the
/// tab separator must be rejected, not injected into the tag line.
#[test]
fn skip_recently_removed_ids_reject_injection() {
    let text = "#EXTM3U\n#EXT-X-VERSION:10\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:0\n\
#EXT-X-SKIP:SKIPPED-SEGMENTS=3,RECENTLY-REMOVED-DATERANGES=\"ad-1\\tad-2\"\n\
#EXTINF:4,\na.mp4\n"
        .replace("\\t", "\t");
    let good = MediaPlaylist::parse(&text, &test_limits()).unwrap();
    // multi-id list round-trips byte-exact
    assert_eq!(good.to_m3u8().unwrap(), text);
    for bad in ["a\"b", "a\rb", "a\nb", "a\tb"] {
        let mut pl = good.clone();
        pl.skip.as_mut().unwrap().recently_removed_daterange_ids = vec![bad.to_string()];
        assert!(
            matches!(pl.to_m3u8(), Err(Error::InvalidQuotedString { .. })),
            "{bad:?}"
        );
    }
}

/// Issue #717 slice 1 fix: an origin that advertises LL-HLS tags but
/// explicitly declines blocking reload (`CAN-BLOCK-RELOAD=NO`) must
/// parse to `can_block_reload == false` — a client inferring support
/// from `low_latency.is_some()` alone would get this wrong.
#[test]
fn real_world_sample_can_block_reload_no_is_parsed_not_inferred() {
    let text = "#EXTM3U\n\
#EXT-X-VERSION:9\n\
#EXT-X-TARGETDURATION:4\n\
#EXT-X-MEDIA-SEQUENCE:0\n\
#EXT-X-PART-INF:PART-TARGET=0.5\n\
#EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=NO,PART-HOLD-BACK=1.5\n\
#EXTINF:4.00000,\n\
seg0.mp4\n";
    let pl = MediaPlaylist::parse(text, &test_limits()).expect("must parse");
    let ll = pl
        .low_latency
        .as_ref()
        .expect("LL config must be present (PART-INF seen)");
    assert!(
        !ll.can_block_reload,
        "CAN-BLOCK-RELOAD=NO must not be inferred as true just because low_latency is Some"
    );
}

/// RFC 8216bis §4.4.3.8: an absent `CAN-BLOCK-RELOAD` attribute (or an
/// entirely absent `#EXT-X-SERVER-CONTROL` tag) means the server does
/// NOT support blocking reload — default `false`, distinct from
/// [`LowLatencyConfig::default()`]'s convenience value of `true`.
#[test]
fn parse_defaults_can_block_reload_false_when_attribute_absent() {
    let text = "#EXTM3U\n\
#EXT-X-VERSION:9\n\
#EXT-X-TARGETDURATION:4\n\
#EXT-X-MEDIA-SEQUENCE:0\n\
#EXT-X-PART-INF:PART-TARGET=0.5\n\
#EXTINF:4.00000,\n\
seg0.mp4\n";
    let pl = MediaPlaylist::parse(text, &test_limits()).expect("must parse");
    let ll = pl
        .low_latency
        .as_ref()
        .expect("LL config must be present (PART-INF seen)");
    assert!(
        !ll.can_block_reload,
        "absent CAN-BLOCK-RELOAD/SERVER-CONTROL must default to false, not true"
    );
}

/// Round trip a `CAN-BLOCK-RELOAD=NO` config through `to_m3u8`/`parse`
/// to prove the renderer emits the actual value (not a hardcoded YES).
#[test]
fn round_trip_can_block_reload_no() {
    let pl = MediaPlaylist {
        version: 9,
        target_duration: 4,
        msn: MediaSequence::new(0),
        discontinuity_sequence: 0,
        segments: vec![MediaSegment {
            uri: "seg0.mp4".into(),
            duration: DecimalSeconds::new(4.0).unwrap(),
            ..Default::default()
        }],
        low_latency: Some(LowLatencyConfig {
            part_target: Some(DecimalSeconds::new(0.5).unwrap()),
            part_hold_back: Some(DecimalSeconds::new(1.5).unwrap()),
            can_block_reload: false,
            ..Default::default()
        }),
        ..Default::default()
    };
    let text = pl.to_m3u8().unwrap();
    assert!(
        text.contains("CAN-BLOCK-RELOAD=NO"),
        "renderer must emit the actual value:\n{text}"
    );
    let parsed = MediaPlaylist::parse(&text, &test_limits()).expect("parse must succeed");
    assert_eq!(parsed, pl, "round trip must be lossless:\n{text}");
}

#[test]
fn parse_ignores_unrecognized_tag_by_preserving_it_into_extra_tags() {
    let text = "#EXTM3U\n\
#EXT-X-VERSION:3\n\
#EXT-X-TARGETDURATION:6\n\
#EXT-X-MEDIA-SEQUENCE:0\n\
#EXT-X-PROGRAM-DATE-TIME:2024-01-01T00:00:00.000Z\n\
#EXTINF:6.000,\n\
s0.m4s\n\
#EXT-X-ENDLIST\n";
    let pl = MediaPlaylist::parse(text, &test_limits()).expect("unrecognized tag must not error");
    // Audit BH-W5: `#EXT-X-PROGRAM-DATE-TIME` is segment-defining, so it
    // is preserved verbatim on the *following* segment's `pre_tags`
    // rather than the playlist-level block.
    assert!(
        pl.segments
            .first()
            .is_some_and(|s| s.program_date_time.is_some()),
        "EXT-X-PROGRAM-DATE-TIME must be preserved as a typed field, not dropped: {:?}",
        pl.segments.first().map(|s| s.program_date_time)
    );
}

#[test]
fn parse_rejects_missing_targetduration() {
    let text = "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:0\n#EXTINF:6.000,\ns0.m4s\n";
    let err =
        MediaPlaylist::parse(text, &test_limits()).expect_err("missing TARGETDURATION must error");
    assert!(matches!(err, Error::HlsParse { .. }));
}

#[test]
fn parse_rejects_malformed_part_missing_duration() {
    let text = "#EXTM3U\n\
#EXT-X-VERSION:9\n\
#EXT-X-TARGETDURATION:4\n\
#EXT-X-PART-INF:PART-TARGET=0.5\n\
#EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=YES,PART-HOLD-BACK=1.5\n\
#EXT-X-PART:URI=\"part.m4s\"\n\
#EXTINF:4.000,\n\
seg.m4s\n";
    let err = MediaPlaylist::parse(text, &test_limits())
        .expect_err("EXT-X-PART without DURATION must error");
    let Error::HlsParse { reason, .. } = err else {
        panic!("expected Error::HlsParse, got {err:?}")
    };
    assert!(reason.contains("DURATION"), "{reason}");
}

#[test]
fn parse_rejects_variant_uri_with_no_preceding_stream_inf() {
    let text = "#EXTM3U\n#EXT-X-VERSION:6\nv300/index.m3u8\n";
    let err =
        MasterPlaylist::parse(text, &test_limits()).expect_err("orphan variant URI must error");
    assert!(matches!(err, Error::HlsParse { .. }));
}

#[test]
fn parse_master_playlist_models_ext_x_media() {
    let text = "#EXTM3U\n\
#EXT-X-VERSION:7\n\
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aac\",NAME=\"English\",DEFAULT=YES,AUTOSELECT=YES,URI=\"eng.m3u8\"\n\
#EXT-X-STREAM-INF:BANDWIDTH=300000,CODECS=\"avc1.64001e,mp4a.40.2\",AUDIO=\"aac\"\n\
v300/index.m3u8\n";
    let pl = MasterPlaylist::parse(text, &test_limits()).expect("EXT-X-MEDIA must parse");
    assert_eq!(pl.variants.len(), 1);
    assert_eq!(pl.media.len(), 1);
    assert_eq!(pl.media[0].name, "English");
}

// -----------------------------------------------------------------------
// Protocol version derivation (RFC 8216bis §8, issue #871) — table-driven
// per private/specs-verified/hls/ietf/rfc8216bis-version-compatibility.md, plus the five named regression
// cases from that issue.
// -----------------------------------------------------------------------

/// A minimal, otherwise-untriggering Media Playlist: integer-second
/// duration, no map/byte-range/iframes-only/skip/extra_tags. Every
/// table-driven test starts here and flips exactly one trigger.
fn base_media_playlist() -> MediaPlaylist {
    MediaPlaylist {
        version: 0,
        target_duration: 6,
        msn: MediaSequence::new(0),
        segments: vec![seg("s0.m4s", 6.0)],
        endlist: true,
        ..Default::default()
    }
}

/// Extract the `#EXT-X-VERSION:<n>` value from rendered text, or `None`
/// if no such line is present.
fn rendered_version(m3u8: &str) -> Option<u8> {
    m3u8.lines()
        .find_map(|l| l.strip_prefix("#EXT-X-VERSION:"))
        .map(|v| v.parse::<u8>().expect("version must be a valid u8"))
}

#[test]
fn version_row1_no_trigger_omits_the_tag() {
    let out = base_media_playlist().to_m3u8().unwrap();
    assert_eq!(rendered_version(&out), None, "no trigger:\n{out}");
}

#[test]
fn version_row2_key_iv_triggers_v2() {
    let mut pl = base_media_playlist();
    pl.extra_tags = vec![
        "#EXT-X-KEY:METHOD=AES-128,URI=\"https://k\",IV=0x00000000000000000000000000000001".into(),
    ];
    let out = pl.to_m3u8().unwrap();
    assert_eq!(rendered_version(&out), Some(2), "{out}");
}

#[test]
fn version_row3_float_extinf_triggers_v3() {
    let mut pl = base_media_playlist();
    pl.segments = vec![seg("s0.m4s", 6.5)];
    let out = pl.to_m3u8().unwrap();
    assert_eq!(rendered_version(&out), Some(3), "{out}");
}

#[test]
fn version_row4_byterange_triggers_v4() {
    let mut pl = base_media_playlist();
    pl.segments[0].byte_range = Some(SubRange {
        length: 1000,
        offset: Some(0),
    });
    let out = pl.to_m3u8().unwrap();
    assert_eq!(rendered_version(&out), Some(4), "{out}");
}

#[test]
fn version_row4_iframes_only_triggers_v4() {
    let mut pl = base_media_playlist();
    pl.iframes_only = true;
    let out = pl.to_m3u8().unwrap();
    assert_eq!(rendered_version(&out), Some(4), "{out}");
}

#[test]
fn version_row5_sample_aes_triggers_v5() {
    let mut pl = base_media_playlist();
    pl.extra_tags = vec!["#EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"https://k\",KEYID=0x01".into()];
    let out = pl.to_m3u8().unwrap();
    assert_eq!(rendered_version(&out), Some(5), "{out}");
}

#[test]
fn version_row5_keyformat_triggers_v5() {
    let mut pl = base_media_playlist();
    pl.extra_tags = vec![
        "#EXT-X-KEY:METHOD=AES-128,URI=\"https://k\",KEYFORMAT=\"com.example\",\
         KEYFORMATVERSIONS=\"1\""
            .into(),
    ];
    let out = pl.to_m3u8().unwrap();
    assert_eq!(rendered_version(&out), Some(5), "{out}");
}

#[test]
fn version_row5_map_with_iframes_only_triggers_v5_not_v6() {
    let mut pl = base_media_playlist();
    pl.iframes_only = true;
    pl.segments[0].map = Some(SharedMap::new(MapTag {
        uri: "init.mp4".into(),
        byte_range: None,
        extra_attrs: Vec::new(),
    }));
    let out = pl.to_m3u8().unwrap();
    assert_eq!(rendered_version(&out), Some(5), "{out}");
}

#[test]
fn version_row6_map_without_iframes_only_triggers_v6() {
    let mut pl = base_media_playlist();
    pl.segments[0].map = Some(SharedMap::new(MapTag {
        uri: "init.mp4".into(),
        byte_range: None,
        extra_attrs: Vec::new(),
    }));
    let out = pl.to_m3u8().unwrap();
    assert_eq!(rendered_version(&out), Some(6), "{out}");
}

#[test]
fn version_row7_media_service_instream_id_triggers_v7_multivariant_only() {
    let mut pl = MasterPlaylist {
        version: 0,
        media: vec![],
        variants: vec![Variant {
            bandwidth: 300_000,
            average_bandwidth: None,
            frame_rate: None,
            codecs: Some("avc1.64001e".into()),
            resolution: None,
            uri: "v300/index.m3u8".into(),
            audio: None,
            video: None,
            subtitles: None,
            closed_captions: None,
            extra_attrs: Vec::new(),
        }],
        iframe_variants: vec![],
        extra_tags: vec![],
        ..Default::default()
    };
    pl.extra_tags = vec![
        "#EXT-X-MEDIA:TYPE=CLOSED-CAPTIONS,GROUP-ID=\"cc\",NAME=\"CC1\",\
         INSTREAM-ID=\"SERVICE1\""
            .into(),
    ];
    let out = pl.to_m3u8().unwrap();
    assert_eq!(rendered_version(&out), Some(7), "{out}");
}

#[test]
fn version_row8_variable_substitution_triggers_v8() {
    let mut pl = base_media_playlist();
    pl.segments = vec![seg("seg-{$id}.m4s", 6.0)];
    let out = pl.to_m3u8().unwrap();
    assert_eq!(rendered_version(&out), Some(8), "{out}");
}

#[test]
fn version_row8_variable_substitution_triggers_v8_multivariant() {
    let pl = MasterPlaylist {
        version: 0,
        media: vec![],
        variants: vec![Variant {
            bandwidth: 300_000,
            average_bandwidth: None,
            frame_rate: None,
            codecs: Some("avc1.64001e".into()),
            resolution: None,
            uri: "{$base}/index.m3u8".into(),
            audio: None,
            video: None,
            subtitles: None,
            closed_captions: None,
            extra_attrs: Vec::new(),
        }],
        iframe_variants: vec![],
        extra_tags: vec![],
        ..Default::default()
    };
    let out = pl.to_m3u8().unwrap();
    assert_eq!(rendered_version(&out), Some(8), "{out}");
}

#[test]
fn version_row9_skip_triggers_v9() {
    let mut pl = base_media_playlist();
    pl.skip = Some(SkipInfo {
        skipped_segments: 5,
        recently_removed_daterange_ids: vec![],
        ..Default::default()
    });
    let out = pl.to_m3u8().unwrap();
    assert_eq!(rendered_version(&out), Some(9), "{out}");
}

#[test]
fn version_row10_skip_replacing_daterange_triggers_v10() {
    let mut pl = base_media_playlist();
    pl.skip = Some(SkipInfo {
        skipped_segments: 5,
        recently_removed_daterange_ids: vec!["ad-1".into()],
        ..Default::default()
    });
    let out = pl.to_m3u8().unwrap();
    assert_eq!(rendered_version(&out), Some(10), "{out}");
}

#[test]
fn version_row11_define_queryparam_triggers_v11() {
    let mut pl = base_media_playlist();
    pl.extra_tags = vec!["#EXT-X-DEFINE:QUERYPARAM=\"auth\"".into()];
    let out = pl.to_m3u8().unwrap();
    assert_eq!(rendered_version(&out), Some(11), "{out}");
}

#[test]
fn version_row11_define_queryparam_triggers_v11_multivariant() {
    let pl = MasterPlaylist {
        version: 0,
        media: vec![],
        variants: vec![Variant {
            bandwidth: 300_000,
            average_bandwidth: None,
            frame_rate: None,
            codecs: Some("avc1.64001e".into()),
            resolution: None,
            uri: "v300/index.m3u8".into(),
            ..Default::default()
        }],
        iframe_variants: vec![],
        extra_tags: vec!["#EXT-X-DEFINE:QUERYPARAM=\"auth\"".into()],
        ..Default::default()
    };
    let out = pl.to_m3u8().unwrap();
    assert_eq!(rendered_version(&out), Some(11), "{out}");
}

#[test]
fn sub_millisecond_seconds_keep_their_exact_decimal_render() {
    let v = DecimalSeconds::new(2.00004).unwrap();
    assert_eq!(super::format_secs(v), "2.00004");
    assert_eq!(super::format_extinf(v), "2.00004");
}

#[test]
fn version_row12_req_scan_sees_session_data_extra_attrs() {
    let attrs = vec![("REQ-FUTURE".to_string(), AttrValue::bare("1").unwrap())];
    let sd = [SessionData {
        data_id: "com.example.id".into(),
        content: SessionDataContent::Value("v".into()),
        language: None,
        extra_attrs: attrs.clone(),
    }];
    assert!(super::version::any_typed_req_attr(
        None,
        &[],
        &sd,
        &[],
        None,
        &[],
        &[],
        &[]
    ));
    let plain = [SessionData {
        extra_attrs: vec![("FUTURE".to_string(), AttrValue::bare("1").unwrap())],
        ..sd[0].clone()
    }];
    assert!(!super::version::any_typed_req_attr(
        None,
        &[],
        &plain,
        &[],
        None,
        &[],
        &[],
        &[]
    ));
}

#[test]
fn version_row12_req_attribute_triggers_v12() {
    let mut pl = base_media_playlist();
    pl.extra_tags = vec!["#EXT-X-FUTURE-FEATURE:REQ-CODEC=\"av01\"".into()];
    let out = pl.to_m3u8().unwrap();
    assert_eq!(rendered_version(&out), Some(12), "{out}");
}

/// Audit BH-W8 (issue #1111): the §8 row-12 `REQ-` scan must see the
/// per-tag `SC`/`PI`/`PH` attribute lists, not a separate playlist-wide
/// union that the renderer never read. A config built directly with a
/// `REQ-` attribute in `sc_extra_attrs` used to render that attribute
/// while leaving `EXT-X-VERSION` at 11 — an under-declaration the §8
/// rule forbids (and the before/after difference is exactly this test:
/// with the duplicate field present the scan missed it).
#[test]
fn version_row12_req_attribute_in_per_tag_lists_triggers_v12() {
    let mut pl = base_media_playlist();
    pl.low_latency = Some(LowLatencyConfig {
        sc_extra_attrs: vec![(
            "REQ-LATENCY".to_string(),
            AttrValue::bare("ultra-low").unwrap(),
        )],
        ..Default::default()
    });
    let out = pl.to_m3u8().unwrap();
    assert!(out.contains("REQ-LATENCY=ultra-low"), "{out}");
    assert_eq!(rendered_version(&out), Some(12), "{out}");

    // Same for PART-INF and PRELOAD-HINT.
    for (list, name) in [("pi", "REQ-VIDEO"), ("ph", "REQ-INFO")] {
        let mut pl = base_media_playlist();
        let attr = vec![(name.to_string(), AttrValue::bare("1").unwrap())];
        let mut ll = LowLatencyConfig::default();
        match list {
            "pi" => ll.pi_extra_attrs = attr,
            _ => ll.ph_extra_attrs = attr,
        }
        pl.low_latency = Some(ll);
        let out = pl.to_m3u8().unwrap();
        assert_eq!(rendered_version(&out), Some(12), "{list}: {out}");
    }
}

#[test]
fn version_row12_req_attribute_triggers_v12_multivariant() {
    let pl = MasterPlaylist {
        version: 0,
        media: vec![],
        variants: vec![Variant {
            bandwidth: 300_000,
            average_bandwidth: None,
            frame_rate: None,
            codecs: Some("avc1.64001e".into()),
            resolution: None,
            uri: "v300/index.m3u8".into(),
            ..Default::default()
        }],
        iframe_variants: vec![],
        extra_tags: vec!["#EXT-X-FUTURE-FEATURE:REQ-CODEC=\"av01\"".into()],
        ..Default::default()
    };
    let out = pl.to_m3u8().unwrap();
    assert_eq!(rendered_version(&out), Some(12), "{out}");
}

#[test]
fn version_row13_media_instream_id_non_cc_triggers_v13_multivariant_only() {
    let pl = MasterPlaylist {
        version: 0,
        media: vec![],
        variants: vec![Variant {
            bandwidth: 300_000,
            average_bandwidth: None,
            frame_rate: None,
            codecs: Some("avc1.64001e".into()),
            resolution: None,
            uri: "v300/index.m3u8".into(),
            ..Default::default()
        }],
        iframe_variants: vec![],
        extra_tags: vec![
            "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aud\",NAME=\"Eng\",INSTREAM-ID=\"CC1\"".into(),
        ],
        ..Default::default()
    };
    let out = pl.to_m3u8().unwrap();
    assert_eq!(rendered_version(&out), Some(13), "{out}");
}

#[test]
fn version_multivariant_no_trigger_omits_the_tag() {
    let pl = MasterPlaylist {
        version: 0,
        media: vec![],
        variants: vec![Variant {
            bandwidth: 300_000,
            average_bandwidth: None,
            frame_rate: None,
            codecs: Some("avc1.64001e".into()),
            resolution: None,
            uri: "v300/index.m3u8".into(),
            ..Default::default()
        }],
        iframe_variants: vec![],
        extra_tags: vec![],
        ..Default::default()
    };
    let out = pl.to_m3u8().unwrap();
    assert_eq!(rendered_version(&out), None, "{out}");
}

// --- The five named regression cases from issue #871 ---

/// Case 1: the specific regression this issue exists for. Shaped like
/// `hls-runtime`'s actual LL-HLS media playlist (fMP4 segments, an
/// `EXT-X-MAP` conveyed via `extra_tags` exactly as that origin emits
/// it, `low_latency` config, no `EXT-X-I-FRAMES-ONLY`, no `EXT-X-SKIP`)
/// — must render **6**, never the old hardcoded **9**.
#[test]
fn named_case_1_fmp4_low_latency_renders_6_not_9() {
    let pl = MediaPlaylist {
        version: 0, // hls-runtime no longer supplies an explicit floor.
        target_duration: 4,
        msn: MediaSequence::new(100),
        segments: vec![MediaSegment {
            uri: "seg-1-100.m4s".into(),
            duration: DecimalSeconds::new(4.0).unwrap(),
            ..Default::default()
        }],
        open_segment: Some(OpenSegment::new(vec![PartSpec {
            uri: "part-1-101.0.m4s".into(),
            duration: DecimalSeconds::new(0.5).unwrap(),
            independent: true,
            ..Default::default()
        }])),
        extra_tags: vec!["#EXT-X-MAP:URI=\"init-1.mp4\"".into()],
        low_latency: Some(LowLatencyConfig {
            part_target: Some(DecimalSeconds::new(0.5).unwrap()),
            part_hold_back: Some(DecimalSeconds::new(1.5).unwrap()),
            ..Default::default()
        }),
        iframes_only: false,
        ..Default::default()
    };
    let out = pl.to_m3u8().unwrap();
    assert_eq!(
        rendered_version(&out),
        Some(6),
        "fMP4 + low-latency must render 6, not the old hardcoded 9:\n{out}"
    );
    assert!(!out.contains("#EXT-X-VERSION:9"), "{out}");
}

/// Case 2: a classic MPEG-TS playlist (no fMP4/LL features at all) whose
/// segment durations are genuine floating-point values renders **3**.
#[test]
fn named_case_2_classic_mpegts_float_extinf_renders_3() {
    let pl = MediaPlaylist {
        version: 0,
        target_duration: 10,
        msn: MediaSequence::new(0),
        segments: vec![
            seg("seg0.ts", 9.009),
            seg("seg1.ts", 9.009),
            seg("seg2.ts", 3.003),
        ],
        endlist: true,
        ..Default::default()
    };
    let out = pl.to_m3u8().unwrap();
    assert_eq!(rendered_version(&out), Some(3), "{out}");
}

/// Case 3: adding `EXT-X-SKIP` to an otherwise-untriggering playlist
/// raises the rendered version to **9** automatically.
#[test]
fn named_case_3_adding_skip_raises_version_to_9() {
    let mut pl = base_media_playlist();
    assert_eq!(
        rendered_version(&pl.to_m3u8().unwrap()),
        None,
        "sanity: no trigger before adding EXT-X-SKIP"
    );
    pl.skip = Some(SkipInfo {
        skipped_segments: 3,
        recently_removed_daterange_ids: vec![],
        ..Default::default()
    });
    let out = pl.to_m3u8().unwrap();
    assert_eq!(rendered_version(&out), Some(9), "{out}");
}

/// Case 4: a playlist triggering nothing renders NO `EXT-X-VERSION` tag
/// at all (RFC 8216bis §8's opening rule).
#[test]
fn named_case_4_no_trigger_renders_no_version_tag() {
    let out = base_media_playlist().to_m3u8().unwrap();
    assert!(!out.contains("#EXT-X-VERSION"), "{out}");
}

/// Case 5: `SAMPLE-AES` (the CBCS CENC key tag this crate's own
/// `cenc_ext_x_key` produces) renders **5**.
#[test]
fn named_case_5_sample_aes_renders_5() {
    let tag = cenc_ext_x_key(CencScheme::Cbcs, &[0xab; 16], "https://k.example/key")
        .expect("valid key_uri")
        .expect("cbcs must emit an EXT-X-KEY tag");
    let mut pl = base_media_playlist();
    pl.extra_tags = vec![tag];
    let out = pl.to_m3u8().unwrap();
    assert_eq!(rendered_version(&out), Some(5), "{out}");
}

// --- F1 + F4: HOLD-BACK and CAN-SKIP-DATERANGES attribute coverage ---

/// RFC 8216bis §4.4.3.8: `CAN-SKIP-DATERANGES=YES` with `CAN-SKIP-UNTIL`
/// must survive parse -> serialize -> re-parse losslessly.
#[test]
fn parse_and_round_trip_can_skip_dateranges_yes() {
    let text = "#EXTM3U\n\
#EXT-X-VERSION:9\n\
#EXT-X-TARGETDURATION:4\n\
#EXT-X-PART-INF:PART-TARGET=0.5\n\
#EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=YES,PART-HOLD-BACK=1.5,CAN-SKIP-UNTIL=24.0,CAN-SKIP-DATERANGES=YES\n\
#EXTINF:4.000,\n\
seg0.m4s\n";
    let pl = MediaPlaylist::parse(text, &test_limits()).expect("parse must succeed");
    let ll = pl.low_latency.as_ref().expect("must have low_latency");
    assert!(
        ll.can_skip_dateranges,
        "CAN-SKIP-DATERANGES=YES must parse to true"
    );
    let round = pl.to_m3u8().unwrap();
    assert!(
        round.contains("CAN-SKIP-DATERANGES=YES"),
        "render must emit CAN-SKIP-DATERANGES=YES:\n{round}"
    );
    let reparse = MediaPlaylist::parse(&round, &test_limits()).expect("reparse must succeed");
    let re_ll = reparse
        .low_latency
        .as_ref()
        .expect("must have low_latency on reparse");
    assert!(
        re_ll.can_skip_dateranges,
        "CAN-SKIP-DATERANGES=YES must survive round trip"
    );
}

/// RFC 8216bis §4.4.3.8: `CAN-SKIP-DATERANGES` suppressed when
/// `CAN-SKIP-UNTIL` is absent (REQUIRES relationship).
#[test]
fn can_skip_dateranges_not_rendered_without_can_skip_until() {
    let pl = MediaPlaylist {
        version: 9,
        target_duration: 4,
        msn: MediaSequence::new(0),
        segments: vec![],
        low_latency: Some(LowLatencyConfig {
            part_target: Some(DecimalSeconds::new(0.5).unwrap()),
            part_hold_back: Some(DecimalSeconds::new(1.5).unwrap()),
            can_skip_until: None,
            can_skip_dateranges: true,
            can_block_reload: true,
            ..Default::default()
        }),
        ..Default::default()
    };
    let out = pl.to_m3u8().unwrap();
    assert!(
        !out.contains("CAN-SKIP-DATERANGES"),
        "CAN-SKIP-DATERANGES must NOT render without CAN-SKIP-UNTIL:\n{out}"
    );
}

/// RFC 8216bis §4.4.3.8: `HOLD-BACK` attribute survives parse ->
/// serialize -> re-parse losslessly.
#[test]
fn parse_and_round_trip_hold_back() {
    let text = "#EXTM3U\n\
#EXT-X-VERSION:9\n\
#EXT-X-TARGETDURATION:4\n\
#EXT-X-PART-INF:PART-TARGET=0.5\n\
#EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=YES,PART-HOLD-BACK=1.5,HOLD-BACK=12.0\n\
#EXTINF:4.000,\n\
seg0.m4s\n";
    let pl = MediaPlaylist::parse(text, &test_limits()).expect("parse must succeed");
    let ll = pl.low_latency.as_ref().expect("must have low_latency");
    assert_eq!(
        ll.hold_back,
        Some(DecimalSeconds::new(12.0).unwrap()),
        "HOLD-BACK=12.0 must parse"
    );
    let round = pl.to_m3u8().unwrap();
    // format_secs renders 12.0 as "12" (no trailing zero).
    assert!(
        round.contains("HOLD-BACK=12"),
        "render must emit HOLD-BACK=12:\n{round}"
    );
    let reparse = MediaPlaylist::parse(&round, &test_limits()).expect("reparse must succeed");
    let re_ll = reparse
        .low_latency
        .as_ref()
        .expect("must have low_latency on reparse");
    assert_eq!(
        re_ll.hold_back,
        Some(DecimalSeconds::new(12.0).unwrap()),
        "HOLD-BACK must survive round trip"
    );
}

/// `HOLD-BACK` omitted when `None` (spec default: 3× Target Duration).
#[test]
fn hold_back_omitted_when_none() {
    let pl = MediaPlaylist {
        version: 9,
        target_duration: 4,
        msn: MediaSequence::new(0),
        segments: vec![MediaSegment {
            uri: "seg0.m4s".into(),
            duration: DecimalSeconds::new(4.0).unwrap(),
            ..Default::default()
        }],
        low_latency: Some(LowLatencyConfig {
            part_target: Some(DecimalSeconds::new(0.5).unwrap()),
            part_hold_back: Some(DecimalSeconds::new(1.5).unwrap()),
            hold_back: None,
            can_block_reload: true,
            ..Default::default()
        }),
        ..Default::default()
    };
    let out = pl.to_m3u8().unwrap();
    assert!(
        !out.contains(",HOLD-BACK="),
        "HOLD-BACK must be absent when None:\n{out}"
    );
}

// --- F3: EXT-X-SESSION-KEY METHOD=NONE rejection ---

/// RFC 8216bis §4.4.6.5: `EXT-X-SESSION-KEY` MUST NOT have a METHOD of
/// NONE. Parsing a playlist with `METHOD=NONE` must error.
#[test]
fn session_key_method_none_is_rejected() {
    let text = "#EXTM3U\n\
#EXT-X-VERSION:6\n\
#EXT-X-STREAM-INF:BANDWIDTH=5000000\n\
v300/index.m3u8\n\
#EXT-X-SESSION-KEY:METHOD=NONE,URI=\"https://k.example/key\"\n";
    let err = MasterPlaylist::parse(text, &test_limits())
        .expect_err("EXT-X-SESSION-KEY with METHOD=NONE must be rejected");
    let Error::HlsParse { reason, .. } = err else {
        panic!("expected Error::HlsParse, got {err:?}")
    };
    assert!(reason.contains("NONE"), "error must mention NONE: {reason}");
}

/// `EXT-X-SESSION-KEY` with a real method (AES-128) is accepted and
/// round-trips.
#[test]
fn session_key_real_method_is_accepted_and_round_trips() {
    let text = "#EXTM3U\n\
#EXT-X-VERSION:6\n\
#EXT-X-STREAM-INF:BANDWIDTH=5000000\n\
v300/index.m3u8\n\
#EXT-X-SESSION-KEY:METHOD=AES-128,URI=\"https://k.example/key\"\n";
    let pl =
        MasterPlaylist::parse(text, &test_limits()).expect("legitimate session key must parse");
    assert_eq!(pl.session_keys.len(), 1);
    assert_eq!(pl.session_keys[0].method, EncryptionMethod::Aes128);
    let round = pl.to_m3u8().unwrap();
    let reparse = MasterPlaylist::parse(&round, &test_limits()).expect("reparse must succeed");
    assert_eq!(reparse.session_keys.len(), 1);
    assert_eq!(reparse.session_keys[0].method, EncryptionMethod::Aes128);
}

/// Interaction test (rebase #893 + #894): EXT-X-SERVER-CONTROL with
/// typed attributes (HOLD-BACK, CAN-SKIP-DATERANGES) plus a REQ-
/// attribute must round-trip all three and compute version 12
/// (RFC 8216bis §8 row 12 + §4.4.3.8). The REQ- attribute must
/// survive in `sc_extra_attrs`/`extra_attrs` and not be swallowed
/// by the typed field parser.
#[test]
fn server_control_typed_and_req_attrs_round_trip_and_version_12() {
    let text = "#EXTM3U\n\
#EXT-X-VERSION:12\n\
#EXT-X-TARGETDURATION:4\n\
#EXT-X-PART-INF:PART-TARGET=0.5,REQ-VIDEO=720p\n\
#EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=YES,PART-HOLD-BACK=1.5,HOLD-BACK=12.0,CAN-SKIP-UNTIL=24.0,CAN-SKIP-DATERANGES=YES,REQ-LATENCY=ultra-low\n\
#EXTINF:4,\n\
seg0.m4s\n";
    let pl = MediaPlaylist::parse(text, &test_limits()).expect("parse must succeed");
    let ll = pl.low_latency.as_ref().expect("must have low_latency");

    // Typed attributes survive.
    assert_eq!(ll.hold_back, Some(DecimalSeconds::new(12.0).unwrap()));
    assert!(ll.can_skip_dateranges);

    // REQ-VIDEO from PART-INF → pi_extra_attrs.
    assert!(
        ll.pi_extra_attrs
            .iter()
            .any(|(k, v)| k == "REQ-VIDEO" && v.as_str() == "720p"),
        "REQ-VIDEO must survive in pi_extra_attrs"
    );

    // REQ-LATENCY from SERVER-CONTROL → sc_extra_attrs.
    assert!(
        ll.sc_extra_attrs
            .iter()
            .any(|(k, v)| k == "REQ-LATENCY" && v.as_str() == "ultra-low"),
        "REQ-LATENCY must survive in sc_extra_attrs"
    );

    // Each tag's own list keeps its own unmodeled attributes.
    assert!(ll.pi_extra_attrs.iter().any(|(k, _)| k == "REQ-VIDEO"));
    assert!(ll.sc_extra_attrs.iter().any(|(k, _)| k == "REQ-LATENCY"));

    // Version must be 12.
    let round = pl.to_m3u8().unwrap();
    assert!(
        round.contains("#EXT-X-VERSION:12"),
        "must emit version 12:\n{round}"
    );

    // Round-trip lossless.
    let reparse = MediaPlaylist::parse(&round, &test_limits()).expect("reparse must succeed");
    let re_ll = reparse
        .low_latency
        .as_ref()
        .expect("must have low_latency on reparse");
    assert_eq!(re_ll.hold_back, Some(DecimalSeconds::new(12.0).unwrap()));
    assert!(re_ll.can_skip_dateranges);
    assert!(re_ll.sc_extra_attrs.iter().any(|(k, _)| k == "REQ-LATENCY"));
    assert!(re_ll.pi_extra_attrs.iter().any(|(k, _)| k == "REQ-VIDEO"));
}

// --- #958 overflow tests: the playlist parses and keeps the range as written; the consumer that resolves it refuses the one segment ---

#[test]
fn byterange_offset_plus_length_overflow_is_kept_and_round_trips() {
    let input = "#EXTM3U\n\
                  #EXT-X-TARGETDURATION:10\n\
                  #EXTINF:10,\n\
                  #EXT-X-BYTERANGE:1@18446744073709551615\n\
                  seg0.ts\n";
    let playlist = MediaPlaylist::parse(input, &test_limits()).expect("parses");
    assert_eq!(
        playlist.segments[0].byte_range,
        Some(SubRange {
            length: 1,
            offset: Some(u64::MAX)
        })
    );
    let again =
        MediaPlaylist::parse(&playlist.to_m3u8().expect("render"), &test_limits()).expect("again");
    assert_eq!(again.segments, playlist.segments);
}

#[test]
fn byterange_exact_max_accepted() {
    let input = "#EXTM3U\n\
                  #EXT-X-TARGETDURATION:10\n\
                  #EXTINF:10,\n\
                  #EXT-X-BYTERANGE:1@18446744073709551614\n\
                  seg0.ts\n";
    let pl = MediaPlaylist::parse(input, &test_limits()).expect("u64::MAX exactly must parse");
    assert_eq!(pl.segments[0].byte_range.as_ref().unwrap().length, 1);
    assert_eq!(
        pl.segments[0].byte_range.as_ref().unwrap().offset,
        Some(u64::MAX - 1)
    );
}

#[test]
fn byterange_no_offset_max_length_accepted() {
    let input = "#EXTM3U\n\
                  #EXT-X-TARGETDURATION:10\n\
                  #EXTINF:10,\n\
                  #EXT-X-BYTERANGE:18446744073709551615\n\
                  seg0.ts\n";
    let pl =
        MediaPlaylist::parse(input, &test_limits()).expect("no offset means no overflow check");
    assert_eq!(pl.segments[0].byte_range.as_ref().unwrap().length, u64::MAX);
    assert!(pl.segments[0].byte_range.as_ref().unwrap().offset.is_none());
}

#[test]
fn map_part_and_hint_byterange_overflow_are_kept() {
    let input = "#EXTM3U\n\
                  #EXT-X-TARGETDURATION:10\n\
                  #EXT-X-PART-INF:PART-TARGET=1.0\n\
                  #EXT-X-MAP:URI=\"init.mp4\",BYTERANGE=\"1@18446744073709551615\"\n\
                  #EXTINF:10,\n\
                  seg0.ts\n\
                  #EXT-X-PART:URI=\"p0.m4s\",DURATION=1.0,BYTERANGE=\"1@18446744073709551615\"\n\
                  #EXT-X-PRELOAD-HINT:TYPE=PART,URI=\"next.m4s\",\
                  BYTERANGE-START=18446744073709551615,BYTERANGE-LENGTH=1\n";
    let playlist = MediaPlaylist::parse(input, &test_limits()).expect("parses");
    let map = playlist.segments[0].map.as_ref().expect("map");
    assert_eq!(map.byte_range.map(|r| r.offset), Some(Some(u64::MAX)));
    let low_latency = playlist.low_latency.as_ref().expect("low latency");
    assert_eq!(low_latency.preload_hint_byte_range_start, Some(u64::MAX));
    assert_eq!(low_latency.preload_hint_byte_range_length, Some(1));
}

#[test]
fn tolerant_master_round_trip_keeps_the_typed_model() {
    let text = "#EXTM3U\n\
#EXT-X-MEDIA:TYPE=BOGUS,GROUP-ID=g,NAME=one,DEFAULT=MAYBE,AUTOSELECT=NO,URI=one.m3u8\n\
#EXT-X-STREAM-INF:BANDWIDTH=bad,CLOSED-CAPTIONS=\"NONE\"\nlow.m3u8\n";
    let first = MasterPlaylist::parse_tolerant(text, &test_limits()).expect("tolerant read");
    let rendered = first.to_m3u8().expect("render");
    let second =
        MasterPlaylist::parse_tolerant(&rendered, &test_limits()).expect("tolerant re-read");
    assert_eq!(first, second);
    assert_eq!(first.playlist(), second.playlist());
}

/// Strict Multivariant parsing identifies `EXT-X-MEDIA` failures by rule
/// kind, while variant failures stay generic (issue #4878 round 3).
#[test]
fn strict_master_media_failures_carry_typed_violation_kinds() {
    use crate::MasterAttributeViolationKind as K;
    let cases: &[(&str, K)] = &[
        ("#EXTM3U\n#EXT-X-MEDIA:GROUP-ID=g,NAME=n\n", K::MissingType),
        (
            "#EXTM3U\n#EXT-X-MEDIA:TYPE=BOGUS,GROUP-ID=g,NAME=n\n",
            K::InvalidType,
        ),
        (
            "#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,NAME=n\n",
            K::MissingGroupId,
        ),
        (
            "#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=g\n",
            K::MissingName,
        ),
        (
            "#EXTM3U\n#EXT-X-MEDIA:TYPE=CLOSED-CAPTIONS,GROUP-ID=g,NAME=n,INSTREAM-ID=\"CC1\",URI=\"cc.m3u8\"\n",
            K::ClosedCaptionsUri,
        ),
        (
            "#EXTM3U\n#EXT-X-MEDIA:TYPE=CLOSED-CAPTIONS,GROUP-ID=g,NAME=n\n",
            K::InstreamId,
        ),
        (
            "#EXTM3U\n#EXT-X-MEDIA:TYPE=VIDEO,GROUP-ID=g,NAME=n,BIT-DEPTH=16\n",
            K::BitDepth,
        ),
        (
            "#EXTM3U\n#EXT-X-MEDIA:TYPE=VIDEO,GROUP-ID=g,NAME=n,SAMPLE-RATE=48000\n",
            K::SampleRate,
        ),
        (
            "#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=g,NAME=n,DEFAULT=YES,AUTOSELECT=NO\n",
            K::DefaultAutoselect,
        ),
        (
            "#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=g,NAME=n,FORCED=YES\n",
            K::Forced,
        ),
    ];
    for (text, expected) in cases {
        let err = MasterPlaylist::parse(text, &test_limits())
            .expect_err("strict parse must reject the malformed EXT-X-MEDIA");
        assert!(
            matches!(&err, Error::MasterAttributeViolation { .. }),
            "{expected:?}: expected a typed master-attribute error, got {err:?}"
        );
        assert_eq!(
            err.master_attribute_violation_kind(),
            Some(*expected),
            "{text}"
        );
    }

    // Uncovered variant failures keep the generic parse error.
    let err = MasterPlaylist::parse(
        "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=bad\nlow.m3u8\n",
        &test_limits(),
    )
    .expect_err("bad BANDWIDTH must be rejected");
    assert!(
        matches!(err, Error::HlsParse { .. }),
        "variant failures must stay HlsParse, got {err:?}"
    );
}
