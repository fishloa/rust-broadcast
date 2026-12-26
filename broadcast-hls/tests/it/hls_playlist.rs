//! Gate tests for HLS playlist output — structural invariants on the
//! generated `#EXTM3U` text.
//!
//! RFC-8216 oracle validation (via `media_doctor::check_hls_playlist`) lives in
//! `media-doctor/tests/it/broadcast_hls_oracle.rs` — a cross-crate test that
//! follows the governing rule that a test touching two crates lives in the
//! topologically highest one.

use broadcast_core::cenc::CencScheme;
use broadcast_hls::{
    DecimalSeconds, Error, MasterPlaylist, MediaPlaylist, MediaSegment, PreloadHint,
    PreloadHintType, Variant, cenc_ext_x_key,
};

#[test]
fn media_playlist_rfc_valid() {
    let pl = MediaPlaylist {
        version: 3,
        target_duration: 10,
        msn: broadcast_hls::MediaSequence::new(0),
        discontinuity_sequence: 0,
        segments: vec![
            MediaSegment {
                uri: "seg0.m4s".into(),
                duration: DecimalSeconds::new(9.009).unwrap(),
                discontinuous: false,
                parts: vec![],
                ..Default::default()
            },
            MediaSegment {
                uri: "seg1.m4s".into(),
                duration: DecimalSeconds::new(9.009).unwrap(),
                discontinuous: false,
                parts: vec![],
                ..Default::default()
            },
            MediaSegment {
                uri: "seg2.m4s".into(),
                duration: DecimalSeconds::new(3.003).unwrap(),
                discontinuous: false,
                parts: vec![],
                ..Default::default()
            },
        ],
        endlist: true,
        extra_tags: vec![
            "#EXT-X-DATERANGE:ID=\"ad-1\",START-DATE=\"2024-01-01T00:00:00.000Z\",DURATION=15.0"
                .into(),
        ],
        low_latency: None,
        iframes_only: false,
        open_segment: None,
        ..Default::default()
    };

    let m3u8 = pl.to_m3u8().unwrap();

    // Structural assertions.
    assert!(m3u8.starts_with("#EXTM3U\n"), "must start with #EXTM3U");
    assert_eq!(
        m3u8.matches("#EXTINF:").count(),
        3,
        "must have exactly 3 #EXTINF: lines"
    );
    assert!(
        m3u8.ends_with("#EXT-X-ENDLIST\n"),
        "must end with #EXT-X-ENDLIST"
    );
}

#[test]
fn master_playlist_structure() {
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
                audio: None,
                video: None,
                subtitles: None,
                closed_captions: None,
                extra_attrs: vec![],
            },
            Variant {
                bandwidth: 800_000,
                average_bandwidth: None,
                frame_rate: None,
                codecs: Some("avc1.640028,mp4a.40.2".into()),
                resolution: Some((1280, 720)),
                uri: "v800/index.m3u8".into(),
                audio: None,
                video: None,
                subtitles: None,
                closed_captions: None,
                extra_attrs: vec![],
            },
        ],
        iframe_variants: vec![],
        ..Default::default()
    };

    let m3u8 = pl.to_m3u8().unwrap();

    assert!(m3u8.starts_with("#EXTM3U"), "must start with #EXTM3U");
    assert_eq!(
        m3u8.matches("#EXT-X-STREAM-INF:").count(),
        2,
        "must have exactly 2 EXT-X-STREAM-INF lines"
    );
    assert!(
        m3u8.contains("v300/index.m3u8"),
        "must contain first variant URI"
    );
    assert!(
        m3u8.contains("v800/index.m3u8"),
        "must contain second variant URI"
    );
    assert!(
        m3u8.contains("RESOLUTION=640x360"),
        "must contain first resolution"
    );
    assert!(
        m3u8.contains("RESOLUTION=1280x720"),
        "must contain second resolution"
    );
}

// ---------------------------------------------------------------------------
// CENC/CBCS HLS signalling (issue #564): #EXT-X-KEY for cbcs, none for cenc.
// ---------------------------------------------------------------------------

const TEST_KID: [u8; 16] = [
    0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef,
];

#[test]
fn cbcs_emits_ext_x_key_sample_aes() {
    let tag = cenc_ext_x_key(
        CencScheme::Cbcs,
        &TEST_KID,
        "https://keyserver.example.com/key",
    )
    .expect("valid key_uri")
    .expect("cbcs must emit an EXT-X-KEY tag");
    assert_eq!(
        tag,
        "#EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"https://keyserver.example.com/key\",\
         KEYFORMAT=\"urn:mpeg:dash:mp4protection:2011\",KEYFORMATVERSIONS=\"1\",\
         KEYID=0x0123456789ABCDEF0123456789ABCDEF"
    );

    // Wired into a real playlist via `extra_tags` (the established hook for
    // arbitrary tag lines, e.g. #EXT-X-DATERANGE) renders before the segments.
    let pl = MediaPlaylist {
        version: 6,
        target_duration: 6,
        msn: broadcast_hls::MediaSequence::new(0),
        discontinuity_sequence: 0,
        segments: vec![MediaSegment {
            uri: "seg0.m4s".into(),
            duration: DecimalSeconds::new(6.0).unwrap(),
            discontinuous: false,
            parts: vec![],
            ..Default::default()
        }],
        endlist: true,
        extra_tags: vec![tag],
        low_latency: None,
        iframes_only: false,
        open_segment: None,
        ..Default::default()
    };
    let m3u8 = pl.to_m3u8().unwrap();
    let key_pos = m3u8.find("#EXT-X-KEY:").expect("EXT-X-KEY line present");
    let extinf_pos = m3u8.find("#EXTINF:").expect("EXTINF line present");
    assert!(
        key_pos < extinf_pos,
        "#EXT-X-KEY must precede the segments it protects"
    );
    assert_eq!(m3u8.matches("#EXT-X-KEY:").count(), 1);
}

#[test]
fn cenc_ctr_emits_sample_aes_ctr_ext_x_key() {
    // Audit BH-W1 (issue #1111): RFC 8216bis §4.4.4.4 defines
    // METHOD=SAMPLE-AES-CTR for `cenc`-protected fMP4, and the IV
    // attribute MUST NOT be present. The old assertion that `cenc` has no
    // HLS key tag contradicted the spec (and this crate's own
    // EncryptionMethod::SampleAesCtr).
    let tag = cenc_ext_x_key(
        CencScheme::Cenc,
        &TEST_KID,
        "https://keyserver.example.com/key",
    )
    .expect("valid key_uri")
    .expect("cenc must emit an EXT-X-KEY tag");
    assert_eq!(
        tag,
        "#EXT-X-KEY:METHOD=SAMPLE-AES-CTR,URI=\"https://keyserver.example.com/key\",\
         KEYFORMAT=\"urn:mpeg:dash:mp4protection:2011\",KEYFORMATVERSIONS=\"1\",\
         KEYID=0x0123456789ABCDEF0123456789ABCDEF"
    );
    assert!(
        !tag.contains("IV="),
        "SAMPLE-AES-CTR must not carry an IV (RFC 8216bis §4.4.4.4)"
    );
}

/// RFC 8216bis §4.4.5.4: a server may leave out an attribute whose value is that
/// of the playlist the report is in.
#[test]
fn a_rendition_report_without_last_msn_has_that_of_its_playlist() {
    let head = "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:40\n";
    let report = "#EXT-X-RENDITION-REPORT:URI=\"b.m3u8\"\n";
    let part = "#EXT-X-PART:DURATION=1,URI=\"p.m4s\"\n";
    for (body, last_msn) in [
        (String::from("#EXTINF:4,\na.m4s\n#EXTINF:4,\nb.m4s\n"), 41),
        (format!("#EXTINF:4,\na.m4s\n{part}"), 41),
        (
            String::from("#EXT-X-SKIP:SKIPPED-SEGMENTS=5\n#EXTINF:4,\na.m4s\n"),
            45,
        ),
    ] {
        let playlist = parse(&format!("{head}{body}{report}"));
        assert_eq!(
            playlist.rendition_reports[0].last_msn,
            broadcast_hls::MediaSequence::new(last_msn),
            "{body}"
        );
        let written = playlist.to_m3u8().unwrap();
        assert!(
            written.contains(&format!("URI=\"b.m3u8\",LAST-MSN={last_msn}\n")),
            "{written}"
        );
    }
}

/// A report or a hint that cannot be read costs neither the playlist nor its own line.
#[test]
fn a_bad_rendition_report_or_preload_hint_is_reported_and_kept() {
    use broadcast_hls::ParseDiagnosticKind::{InvalidPreloadHint, InvalidRenditionReport};
    for (line, kind) in [
        (
            "#EXT-X-RENDITION-REPORT:LAST-MSN=4",
            Some(InvalidRenditionReport),
        ),
        (
            "#EXT-X-RENDITION-REPORT:URI=\"b.m3u8\",LAST-MSN=x",
            Some(InvalidRenditionReport),
        ),
        ("#EXT-X-PRELOAD-HINT:TYPE=PART", Some(InvalidPreloadHint)),
        ("#EXT-X-PRELOAD-HINT:TYPE=KEY,URI=\"k\"", None),
    ] {
        let playlist = parse(&format!(
            "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXTINF:4,\na.m4s\n{line}\n"
        ));
        assert_eq!(playlist.segments.len(), 1);
        assert!(playlist.rendition_reports.is_empty() && playlist.low_latency.is_none());
        let kinds: Vec<_> = playlist.diagnostics.iter().map(|d| d.kind).collect();
        assert_eq!(kinds, Vec::from_iter(kind), "{line}");
        assert!(playlist.to_m3u8().unwrap().contains(line), "{line}");
    }
}

#[test]
fn a_part_hint_and_a_map_hint_are_both_kept() {
    const PART: &str = "#EXT-X-PRELOAD-HINT:TYPE=PART,URI=\"p.mp4\",BYTERANGE-START=100\n";
    const MAP: &str = "#EXT-X-PRELOAD-HINT:TYPE=MAP,URI=\"init.mp4\"\n";
    for hints in [[PART, MAP], [MAP, PART]] {
        let playlist = parse(&format!(
            "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXTINF:4,\na.m4s\n{}",
            hints.concat()
        ));
        let ll = playlist.low_latency.as_ref().unwrap();
        assert_eq!(ll.preload_hint_type, PreloadHintType::Part);
        assert_eq!(ll.preload_hint_part.as_deref(), Some("p.mp4"));
        assert_eq!(ll.preload_hint_byte_range_start, Some(100));
        let map = PreloadHint::new(PreloadHintType::Map, "init.mp4".into());
        assert_eq!(ll.other_preload_hints, [map]);
        let written = playlist.to_m3u8().unwrap();
        assert!(written.contains(PART) && written.contains(MAP), "{written}");
        assert_eq!(parse(&written), playlist);
    }
}

#[test]
fn a_title_with_a_quote_is_written_back() {
    let line = "#EXTINF:4,The \"Late\" Show\n";
    let playlist = parse(&format!("#EXTM3U\n#EXT-X-TARGETDURATION:4\n{line}a.m4s\n"));
    assert!(playlist.to_m3u8().unwrap().contains(line));
}

#[test]
fn a_part_hold_back_between_two_and_three_part_targets_is_kept() {
    let line = "#EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=YES,PART-HOLD-BACK=1.2\n";
    let playlist = parse(&format!(
        "#EXTM3U\n#EXT-X-TARGETDURATION:4\n{line}#EXT-X-PART-INF:PART-TARGET=0.5\n"
    ));
    let held = playlist.low_latency.as_ref().unwrap().part_hold_back;
    assert_eq!(held.map(|h| h.get()), Some(1.2));
    assert!(playlist.to_m3u8().unwrap().contains(line));
}

#[test]
fn an_empty_list_of_removed_date_ranges_is_written_back() {
    let line = "#EXT-X-SKIP:SKIPPED-SEGMENTS=3,RECENTLY-REMOVED-DATERANGES=\"\"\n";
    let playlist = parse(&format!(
        "#EXTM3U\n#EXT-X-TARGETDURATION:4\n{line}#EXTINF:4,\na.m4s\n"
    ));
    assert!(playlist.to_m3u8().unwrap().contains(line));
}

fn parse(text: &str) -> MediaPlaylist {
    MediaPlaylist::parse(text, &crate::support::limits()).expect("parse")
}

#[test]
fn server_control_without_parts_renders_no_zero_part_inf() {
    // Audit BH-W3 (issue #1111): a Media Playlist may carry
    // #EXT-X-SERVER-CONTROL (blocking reload / delta updates) without any
    // Partial Segments (RFC 8216bis §4.4.3.8). Previously parse set
    // part_target/part_hold_back to 0, and re-render fabricated
    // PART-TARGET=0 / PART-HOLD-BACK=0.
    let src = "#EXTM3U\n#EXT-X-TARGETDURATION:4\n\
               #EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=YES,CAN-SKIP-UNTIL=36,HOLD-BACK=12\n\
               #EXTINF:4,\nseg.m4s\n#EXT-X-ENDLIST\n";
    let pl = MediaPlaylist::parse(src, &crate::support::limits()).expect("must parse");
    let ll = pl
        .low_latency
        .as_ref()
        .expect("SERVER-CONTROL sets low_latency");
    assert_eq!(ll.part_target, None, "no PART-INF seen -> no part target");
    assert_eq!(ll.part_hold_back, None, "no PART-HOLD-BACK seen");
    assert_eq!(ll.hold_back, Some(DecimalSeconds::new(12.0).unwrap()));

    let rendered = pl.to_m3u8().unwrap();
    assert!(
        !rendered.contains("#EXT-X-PART-INF"),
        "must not emit PART-INF the input never had:\n{rendered}"
    );
    assert!(
        !rendered.contains("PART-HOLD-BACK"),
        "must not emit PART-HOLD-BACK the input never had:\n{rendered}"
    );
    // Parse -> render -> parse is stable (no zero values creep back in).
    let pl2 = MediaPlaylist::parse(&rendered, &crate::support::limits()).expect("re-parse");
    assert_eq!(pl2.low_latency, pl.low_latency);
    assert_eq!(pl2.to_m3u8().unwrap(), rendered);
}

#[test]
fn ll_hls_and_master_durations_reject_non_conformant_decimals() {
    // Audit BH-W4 (issue #1111): the strict §4.2 grammar must gate EVERY
    // decimal attribute, not just EXTINF. These all used to parse via
    // f64::from_str's permissive grammar.
    let cases: &[(&str, &[&str])] = &[
        (
            "#EXT-X-PART-INF:PART-TARGET=%s",
            &["nan", "inf", "1e308", "+3", "-1"],
        ),
        (
            "#EXT-X-SERVER-CONTROL:PART-HOLD-BACK=%s",
            &["nan", "infinity", "1e5", "+2"],
        ),
        (
            "#EXT-X-SERVER-CONTROL:CAN-SKIP-UNTIL=%s",
            &["nan", "1e5", "-1"],
        ),
        ("#EXT-X-SERVER-CONTROL:HOLD-BACK=%s", &["nan", "1e5", "-1"]),
    ];
    for (tmpl, bads) in cases {
        for bad in *bads {
            let src = format!(
                "#EXTM3U\n#EXT-X-TARGETDURATION:4\n{}\n#EXTINF:4,\nseg.m4s\n",
                tmpl.replace("%s", bad)
            );
            assert!(
                matches!(
                    MediaPlaylist::parse(&src, &crate::support::limits()),
                    Err(broadcast_hls::Error::HlsParse { .. })
                ),
                "{} must be rejected",
                tmpl.replace("%s", bad)
            );
        }
    }
    // EXT-X-PART DURATION.
    for bad in ["nan", "1e5"] {
        let src = format!(
            "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-PART:DURATION={bad},URI=\"p.m4s\"\n#EXTINF:4,\nseg.m4s\n"
        );
        assert!(
            matches!(
                MediaPlaylist::parse(&src, &crate::support::limits()),
                Err(broadcast_hls::Error::HlsParse { .. })
            ),
            "EXT-X-PART DURATION={bad} must be rejected"
        );
    }
    // Master Playlist BANDWIDTH (decimal-integer): nan/exponent rejected.
    for bad in ["nan", "1e10", "+7", "-7", "1.5"] {
        let src = format!("#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH={bad}\nv.m3u8\n");
        assert!(
            matches!(
                MasterPlaylist::parse(&src, &crate::support::limits()),
                Err(broadcast_hls::Error::HlsParse { .. })
            ),
            "BANDWIDTH={bad} must be rejected"
        );
    }
}

/// Audit BH-W5 (issue #1111): a segment-defining tag must re-render *in
/// place*, not hoisted to one playlist-level block before every segment.
/// Hoisting a key rotation applies the last key to the whole playlist (the
/// earlier segments fail to decrypt) and collapses the
/// `#EXT-X-PROGRAM-DATE-TIME` timeline (the last one wins), so the tag
/// positions in the rendered bytes are checked directly, not just the
/// parsed structs.
#[test]
fn segment_defining_tags_render_in_place_not_hoisted() {
    let key_a = r#"#EXT-X-KEY:METHOD=AES-128,URI="https://example.com/a.key""#;
    let key_b = r#"#EXT-X-KEY:METHOD=AES-128,URI="https://example.com/b.key""#;
    let pdt0 = "#EXT-X-PROGRAM-DATE-TIME:2024-01-01T00:00:00.000Z";
    let pdt1 = "#EXT-X-PROGRAM-DATE-TIME:2024-01-01T00:06:00.000Z";
    let text = [
        "#EXTM3U",
        "#EXT-X-VERSION:3",
        "#EXT-X-TARGETDURATION:6",
        "#EXT-X-MEDIA-SEQUENCE:0",
        key_a,
        pdt0,
        "#EXTINF:6,",
        "s0.m4s",
        key_b,
        pdt1,
        "#EXTINF:6,",
        "s1.m4s",
        "#EXT-X-ENDLIST",
        "",
    ]
    .join(
        "
",
    );

    let pl = MediaPlaylist::parse(&text, &crate::support::limits()).expect("must parse");
    assert_eq!(pl.segments[0].pre_tags, vec![key_a.to_string()]);
    assert_eq!(
        pl.segments[0].program_date_time,
        Some(
            broadcast_hls::ProgramDateTime::parse(
                pdt0.strip_prefix("#EXT-X-PROGRAM-DATE-TIME:").unwrap()
            )
            .unwrap()
        )
    );
    assert_eq!(pl.segments[1].pre_tags, vec![key_b.to_string()]);
    assert_eq!(
        pl.segments[1].program_date_time,
        Some(
            broadcast_hls::ProgramDateTime::parse(
                pdt1.strip_prefix("#EXT-X-PROGRAM-DATE-TIME:").unwrap()
            )
            .unwrap()
        )
    );
    assert_eq!(pl.extra_tags, Vec::<String>::new(), "no hoisted block");

    let out = pl.to_m3u8().unwrap();
    assert_eq!(out, text, "segment-defining tags must render in place");
    let (ka, kb) = (out.find(key_a).unwrap(), out.find(key_b).unwrap());
    let (s0, s1) = (out.find("s0.m4s").unwrap(), out.find("s1.m4s").unwrap());
    assert!(
        ka < s0 && s0 < kb && kb < s1,
        "key A before s0, key B before s1"
    );
    let parsed =
        MediaPlaylist::parse(&out, &crate::support::limits()).expect("re-parse must succeed");
    assert_eq!(parsed, pl, "round trip must be lossless");
}

/// Audit BH-W5, open-segment half: segment-defining tags after the last
/// closed segment belong to the in-progress segment and must survive the
/// round trip (previously they were dropped or hoisted out of position).
#[test]
fn open_segment_keeps_its_segment_defining_tags() {
    let key_b = r#"#EXT-X-KEY:METHOD=AES-128,URI="https://example.com/b.key""#;
    let text = [
        "#EXTM3U",
        "#EXT-X-VERSION:9",
        "#EXT-X-TARGETDURATION:4",
        "#EXT-X-MEDIA-SEQUENCE:0",
        "#EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=NO",
        "#EXTINF:4,",
        "s0.m4s",
        r#"#EXT-X-PART:DURATION=1,URI="s1.0.m4s""#,
        key_b,
        "",
    ]
    .join(
        "
",
    );

    let pl = MediaPlaylist::parse(&text, &crate::support::limits()).expect("must parse");
    let open = pl.open_segment.as_ref().expect("open segment expected");
    assert_eq!(open.pre_tags, vec![key_b.to_string()]);
    assert_eq!(pl.extra_tags, Vec::<String>::new());
    let out = pl.to_m3u8().unwrap();
    assert_eq!(out, text, "open-segment pre-tags must render in place");
    let parsed =
        MediaPlaylist::parse(&out, &crate::support::limits()).expect("re-parse must succeed");
    assert_eq!(parsed, pl, "round trip must be lossless");
}

/// Audit BH-W6 (issue #1111): `CODECS` is optional on `#EXT-X-STREAM-INF`,
/// so an absent attribute must stay absent — not become the invalid empty
/// `CODECS=""`, which a strict client rejects as a malformed codec list.
#[test]
fn stream_inf_without_codecs_omits_the_attribute() {
    let src = "#EXTM3U\n\
#EXT-X-STREAM-INF:BANDWIDTH=5000000\n\
v5.m3u8\n";
    let mpl = MasterPlaylist::parse(src, &crate::support::limits()).expect("must parse");
    assert_eq!(mpl.variants[0].codecs, None);
    let out = mpl.to_m3u8().unwrap();
    assert!(
        !out.contains("CODECS"),
        "an absent CODECS must not render CODECS=\"\":\n{out}"
    );
    assert!(out.contains("#EXT-X-STREAM-INF:BANDWIDTH=5000000\n"));
    // And the round trip stays lossless.
    assert_eq!(
        MasterPlaylist::parse(&out, &crate::support::limits()).expect("re-parse"),
        mpl
    );

    // A present CODECS still renders quoted (and still round-trips).
    let src = "#EXTM3U\n\
#EXT-X-STREAM-INF:BANDWIDTH=1000,CODECS=\"avc1.640020\"\n\
v.m3u8\n";
    let mpl = MasterPlaylist::parse(src, &crate::support::limits()).expect("must parse");
    assert_eq!(mpl.variants[0].codecs.as_deref(), Some("avc1.640020"));
    assert_eq!(mpl.to_m3u8().unwrap(), src);
}

/// Audit BH-W7 (issue #1111): a field the renderer places inside an RFC 8216
/// §4.2 quoted-string or emits as a URI must not be able to inject a tag
/// line or break out of the attribute list. `"`, CR and LF are the three
/// characters that can do either, so each is rejected (both by the
/// per-field constructors and by `to_m3u8`, for a playlist built by hand).
#[test]
fn render_rejects_injection_characters_in_uris_and_quoted_strings() {
    use broadcast_hls::{Error, Variant};

    for bad in [
        "#EXT-X-STREAM-INF:BANDWIDTH=1,CODECS=\"a\"\n#EXT-X-ENDLIST",
        "v.m3u8\n#EXT-X-ENDLIST",
        "v\"quoted\".m3u8",
        "v\rm.m3u8",
    ] {
        let mpl = MasterPlaylist {
            media: vec![],
            variants: vec![Variant {
                bandwidth: 1,
                average_bandwidth: None,
                frame_rate: None,
                uri: bad.to_string(),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert!(
            matches!(mpl.to_m3u8(), Err(Error::InvalidUri { .. })),
            "variant URI {bad:?} must be rejected"
        );
    }

    // A CODECS carrying a newline would inject a tag inside the attribute
    // list; a bare `"` would end the quoted-string early.
    for bad in ["avc1.640020\n#EXT-X-ENDLIST", "avc1.640020\",X=\"y"] {
        let mpl = MasterPlaylist {
            media: vec![],
            variants: vec![Variant {
                bandwidth: 1,
                average_bandwidth: None,
                frame_rate: None,
                codecs: Some(bad.to_string()),
                uri: "v.m3u8".to_string(),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert!(
            matches!(mpl.to_m3u8(), Err(Error::InvalidQuotedString { .. })),
            "CODECS {bad:?} must be rejected"
        );
    }

    // A segment URI, and a `#EXT-X-DEFINE`/pre-tag body, are the same class
    // of vector on a Media Playlist.
    let pl = MediaPlaylist {
        target_duration: 6,
        segments: vec![MediaSegment {
            uri: "seg.m4s\n#EXT-X-ENDLIST".into(),
            duration: DecimalSeconds::new(6.0).unwrap(),
            ..Default::default()
        }],
        ..Default::default()
    };
    assert!(matches!(pl.to_m3u8(), Err(Error::InvalidUri { .. })));

    let pl = MediaPlaylist {
        target_duration: 6,
        extra_tags: vec!["#EXT-X-FOO:V=1\n#EXT-X-ENDLIST".into()],
        ..Default::default()
    };
    assert!(matches!(
        pl.to_m3u8(),
        Err(Error::InvalidQuotedString { .. })
    ));

    // The happy path still renders.
    let pl = MediaPlaylist {
        target_duration: 6,
        segments: vec![MediaSegment {
            uri: "seg.m4s".into(),
            duration: DecimalSeconds::new(6.0).unwrap(),
            ..Default::default()
        }],
        ..Default::default()
    };
    assert!(pl.to_m3u8().unwrap().contains("seg.m4s\n"));
    let mpl = MasterPlaylist {
        media: vec![],
        variants: vec![Variant {
            bandwidth: 1,
            average_bandwidth: None,
            frame_rate: None,
            codecs: Some("avc1.640020".to_string()),
            uri: "v.m3u8".to_string(),
            ..Default::default()
        }],
        ..Default::default()
    };
    assert!(mpl.to_m3u8().unwrap().contains(",CODECS=\"avc1.640020\""));
}

/// Audit 20 finding 51 (issue #2862): an opaque `extra_tags`/`pre_tags` line
/// is emitted verbatim, so it must actually be a tag. A bare `seg9.ts` would
/// render as a URI line (a segment reference the caller never meant), and an
/// empty or non-`#EXT` line is refused rather than injected.
#[test]
fn render_rejects_a_non_tag_extra_or_pre_tag_line() {
    use broadcast_hls::Error;

    for bad in ["", "seg9.ts", "EXT-X-FOO:V=1", "# seg"] {
        let pl = MediaPlaylist {
            target_duration: 6,
            extra_tags: vec![bad.to_string()],
            ..Default::default()
        };
        assert!(
            matches!(pl.to_m3u8(), Err(Error::InvalidTagLine { .. })),
            "playlist-level {bad:?} must be rejected"
        );

        let pl = MediaPlaylist {
            target_duration: 6,
            segments: vec![MediaSegment {
                uri: "seg.m4s".into(),
                duration: DecimalSeconds::new(6.0).unwrap(),
                pre_tags: vec![bad.to_string()],
                ..Default::default()
            }],
            ..Default::default()
        };
        assert!(
            matches!(pl.to_m3u8(), Err(Error::InvalidTagLine { .. })),
            "segment pre-tag {bad:?} must be rejected"
        );
    }

    let pl = MediaPlaylist {
        target_duration: 6,
        extra_tags: vec!["#EXT-X-FOO:V=1".into()],
        ..Default::default()
    };
    assert!(pl.to_m3u8().unwrap().contains("#EXT-X-FOO:V=1"));
}

/// Audit 20 finding 41 (issue #2852): `parse` takes the caller's limits and
/// rejects an over-limit playlist with a typed error.
#[test]
fn parse_enforces_playlist_byte_and_segment_limits() {
    use broadcast_hls::Error;

    let text = "#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXTINF:2.0,\nseg.ts\n";
    let mut limits = crate::support::limits();
    limits.max_playlist_bytes = 16;
    assert!(
        matches!(
            MediaPlaylist::parse(text, &limits),
            Err(Error::TooLarge {
                what: "playlist bytes",
                ..
            })
        ),
        "an over-size playlist must be refused"
    );
    assert!(
        MediaPlaylist::parse(text, &crate::support::limits()).is_ok(),
        "a playlist within the bound parses"
    );

    let two = "#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXTINF:2.0,\nseg0.ts\n\
               #EXTINF:2.0,\nseg1.ts\n";
    let mut limits = crate::support::limits();
    limits.max_segments = 1;
    assert!(
        matches!(
            MediaPlaylist::parse(two, &limits),
            Err(Error::TooLarge {
                what: "media segments",
                ..
            })
        ),
        "a playlist over the segment cap must be refused"
    );
    let one = "#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXTINF:2.0,\nseg0.ts\n";
    assert!(
        MediaPlaylist::parse(one, &limits).is_ok(),
        "a playlist exactly at the cap must parse"
    );

    let master = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1\nv.m3u8\n";
    let mut limits = crate::support::limits();
    limits.max_playlist_bytes = 16;
    assert!(matches!(
        MasterPlaylist::parse(master, &limits),
        Err(Error::TooLarge { .. })
    ));
}

/// Audit 21 finding 40 (issue #2935): the caps are inclusive boundaries and
/// the reported `len` is the observed size, not an off-by-one derivation.
/// A playlist of exactly `max_playlist_bytes` MUST be accepted; `+1` MUST be
/// refused reporting that exact length.
#[test]
fn limits_boundaries_are_inclusive_and_report_the_observed_length() {
    fn pad_to(base: &str, n: usize) -> String {
        assert!(base.len() <= n, "base {} longer than pad {n}", base.len());
        let mut out = String::from(base);
        if out.len() < n {
            out.push('#');
            while out.len() < n {
                out.push('x');
            }
        }
        out
    }

    let media_base = "#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXTINF:2.0,\nseg.ts\n";
    let media_n: usize = 200;
    let mut for_media = crate::support::limits();
    for_media.max_playlist_bytes = media_n;
    let at_cap = pad_to(media_base, media_n);
    assert_eq!(at_cap.len(), media_n);
    assert!(
        MediaPlaylist::parse(&at_cap, &for_media).is_ok(),
        "a playlist of exactly max_playlist_bytes must parse"
    );
    let over_cap = pad_to(media_base, media_n + 1);
    assert_eq!(
        MediaPlaylist::parse(&over_cap, &for_media),
        Err(Error::too_large("playlist bytes", media_n + 1, media_n))
    );

    let master_base = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1\nv.m3u8\n";
    let master_n: usize = 120;
    let mut for_master = crate::support::limits();
    for_master.max_playlist_bytes = master_n;
    let at_cap = pad_to(master_base, master_n);
    assert_eq!(at_cap.len(), master_n);
    assert!(
        MasterPlaylist::parse(&at_cap, &for_master).is_ok(),
        "a master playlist of exactly max_playlist_bytes must parse"
    );
    let over_cap = pad_to(master_base, master_n + 1);
    assert_eq!(
        MasterPlaylist::parse(&over_cap, &for_master),
        Err(Error::too_large("playlist bytes", master_n + 1, master_n))
    );

    let three_segments = "#EXTM3U\n#EXT-X-TARGETDURATION:2\n\
#EXTINF:2.0,\nseg0.ts\n#EXTINF:2.0,\nseg1.ts\n#EXTINF:2.0,\nseg2.ts\n";
    let four_segments = "#EXTM3U\n#EXT-X-TARGETDURATION:2\n\
#EXTINF:2.0,\nseg0.ts\n#EXTINF:2.0,\nseg1.ts\n#EXTINF:2.0,\nseg2.ts\n\
#EXTINF:2.0,\nseg3.ts\n";
    let mut three_max = crate::support::limits();
    three_max.max_segments = 3;
    assert_eq!(
        MediaPlaylist::parse(three_segments, &three_max)
            .map(|p| p.segments.len())
            .ok(),
        Some(3),
        "a playlist of exactly max_segments must parse"
    );
    assert_eq!(
        MediaPlaylist::parse(four_segments, &three_max),
        Err(Error::too_large("media segments", 4, 3))
    );
}

/// Audit 21 finding 41 (issue #2936): `parse_iv` validates length AND hex
/// digits. A 31- or 33-digit all-hex `IV` must be a typed error, never the
/// slice-overrun panic an `||` validator would cause, and a 32-digit value
/// is the 16 bytes it spells.
#[test]
fn wrong_length_hex_iv_is_a_typed_error_not_a_panic() {
    let valid = "0x000102030405060708090a0b0c0d0e0f";
    assert_eq!(valid.len(), 34);
    let short = "0x000102030405060708090a0b0c0d0e0";
    assert_eq!(short.len(), 33);
    let long = "0x000102030405060708090a0b0c0d0e0f00";
    assert_eq!(long.len(), 36);
    let non_hex = "0x000102030405060708090a0b0c0d0g0f";
    assert_eq!(non_hex.len(), 34);

    fn media_key_playlist(iv: &str) -> String {
        format!(
            "#EXTM3U\n#EXT-X-TARGETDURATION:4\n\
#EXT-X-KEY:METHOD=AES-128,URI=\"k.bin\",IV={iv}\n#EXTINF:4,\ns.ts\n#EXT-X-ENDLIST\n"
        )
    }

    for bad in [short, long, non_hex] {
        let playlist =
            MediaPlaylist::parse(&media_key_playlist(bad), &crate::support::limits()).unwrap();
        assert_eq!(
            playlist.segment_keys(),
            Err(Error::invalid_iv(bad.to_string())),
            "{bad:?}"
        );
    }

    let playlist =
        MediaPlaylist::parse(&media_key_playlist(valid), &crate::support::limits()).unwrap();
    let keys = playlist.segment_keys().unwrap();
    assert_eq!(
        keys[0].as_ref().unwrap().iv,
        Some([0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15])
    );
}

/// Audit 21 finding 41 (issue #2936): the key in effect for the open
/// (in-progress) segment is the last `#EXT-X-KEY` seen, and a session key
/// may never be `METHOD=NONE`.
#[test]
fn open_segment_key_and_session_key_none_are_pinned() {
    use broadcast_hls::EncryptionMethod;

    let text = "#EXTM3U\n#EXT-X-TARGETDURATION:4\n\
#EXTINF:4,\nseg0.ts\n\
#EXT-X-KEY:METHOD=AES-128,URI=\"k.bin\",IV=0x000102030405060708090a0b0c0d0e0f\n\
#EXTINF:4,\nseg1.ts\n\
#EXT-X-PART:DURATION=1.0,URI=\"part0.m4s\"\n";
    let pl = MediaPlaylist::parse(text, &crate::support::limits()).unwrap();
    let keys = pl.segment_keys().unwrap();
    assert_eq!(keys[0], None, "segment 0 precedes the key");
    let open = pl
        .open_segment_key()
        .unwrap()
        .expect("the open segment inherits the last key");
    assert_eq!(open.method, EncryptionMethod::Aes128);
    assert_eq!(open.uri.as_deref(), Some("k.bin"));
    assert_eq!(open.iv, Some(keys[1].clone().unwrap().iv.unwrap()));

    let master = "#EXTM3U\n#EXT-X-SESSION-KEY:METHOD=NONE\n\
#EXT-X-STREAM-INF:BANDWIDTH=1\nv.m3u8\n";
    assert!(
        matches!(
            MasterPlaylist::parse(master, &crate::support::limits()),
            Err(Error::HlsParse { ref reason, .. }) if reason.contains("MUST NOT be NONE")
        ),
        "a session key with METHOD=NONE must be refused"
    );
}

/// Audit 21 finding 41 (issue #2936): `#EXT-X-MAP` before the first segment
/// applies to every segment, `TYPE=MAP` is a typed preload hint, and
/// `FORMAT=RAW` is a typed session-data format.
#[test]
fn map_preload_hint_and_session_data_arms_are_pinned() {
    use broadcast_hls::{PreloadHintType, SessionDataContent, SessionDataFormat};

    let text = "#EXTM3U\n#EXT-X-TARGETDURATION:4\n\
#EXT-X-MAP:URI=\"init.mp4\",BYTERANGE=\"100@0\"\n\
#EXTINF:4,\nseg0.ts\n#EXTINF:4,\nseg1.ts\n";
    let pl = MediaPlaylist::parse(text, &crate::support::limits()).unwrap();
    let map = pl.segments[0].map.as_ref().expect("first segment's MAP");
    assert_eq!(map.uri, "init.mp4");
    assert_eq!(pl.segments[1].map.as_ref().map(|m| &m.uri), Some(&map.uri));

    let ll = "#EXTM3U\n#EXT-X-TARGETDURATION:4\n\
#EXTINF:4,\nseg0.ts\n\
#EXT-X-PART:DURATION=1.0,URI=\"part0.m4s\"\n\
#EXT-X-PRELOAD-HINT:TYPE=MAP,URI=\"init.mp4\"\n";
    let pl = MediaPlaylist::parse(ll, &crate::support::limits()).unwrap();
    let config = pl.low_latency.as_ref().expect("LL-HLS config");
    assert_eq!(config.preload_hint_type, PreloadHintType::Map);
    assert_eq!(config.preload_hint_part.as_deref(), Some("init.mp4"));

    let master = "#EXTM3U\n\
#EXT-X-SESSION-DATA:DATA-ID=\"com.example.x\",URI=\"x.json\",FORMAT=RAW\n\
#EXT-X-STREAM-INF:BANDWIDTH=1\nv.m3u8\n";
    let m = MasterPlaylist::parse(master, &crate::support::limits()).unwrap();
    assert_eq!(
        m.session_data[0].content,
        SessionDataContent::Uri {
            uri: "x.json".to_string(),
            format: SessionDataFormat::Raw,
        }
    );
}

/// Audit 21 finding 41 (issue #2936): the typed VIDEO/CLOSED-CAPTIONS group
/// references are pulled out of the unmodeled attribute bag, and an
/// unrecognized tag that is not segment-scoped stays playlist-level.
#[test]
fn group_references_and_segment_scoping_are_pinned() {
    use broadcast_hls::{AttrValue, ClosedCaptionsRef};

    let master = "#EXTM3U\n\
#EXT-X-MEDIA:TYPE=VIDEO,GROUP-ID=\"v\",NAME=\"main\"\n\
#EXT-X-MEDIA:TYPE=CLOSED-CAPTIONS,GROUP-ID=\"cc\",NAME=\"cc1\",INSTREAM-ID=\"CC1\"\n\
#EXT-X-STREAM-INF:BANDWIDTH=1,VIDEO=\"v\",CLOSED-CAPTIONS=\"cc\"\nv.m3u8\n";
    let m = MasterPlaylist::parse(master, &crate::support::limits()).unwrap();
    assert_eq!(m.variants[0].video.as_deref(), Some("v"));
    assert_eq!(
        m.variants[0].closed_captions,
        Some(ClosedCaptionsRef::Group("cc".to_string()))
    );
    assert!(
        !AttrValue::for_attr("CLOSED-CAPTIONS", "NONE")
            .unwrap()
            .is_quoted(),
        "CLOSED-CAPTIONS=NONE is a bare enumerated-string (§4.4.6.2.1)"
    );
    assert!(
        AttrValue::for_attr("CLOSED-CAPTIONS", "cc")
            .unwrap()
            .is_quoted(),
        "a CLOSED-CAPTIONS group id is a quoted-string"
    );

    let text = "#EXTM3U\n#EXT-X-TARGETDURATION:4\n\
#EXTINF:4,\nseg0.ts\n#EXT-X-CUSTOM-TAG:1\n#EXTINF:4,\nseg1.ts\n";
    let pl = MediaPlaylist::parse(text, &crate::support::limits()).unwrap();
    assert_eq!(pl.extra_tags, vec!["#EXT-X-CUSTOM-TAG:1".to_string()]);
    assert!(pl.segments[1].pre_tags.is_empty());
    assert!(pl.segments[0].pre_tags.is_empty());
}

/// Audit BH-W9 (issue #1111): `#EXT-X-STREAM-INF` MUST be followed by the
/// URI line of the Variant it describes (RFC 8216bis §4.4.6.2). A second
/// STREAM-INF, or EOF, before that line is a truncated playlist — silently
/// overwriting the pending variant (or dropping it) loses the information
/// before any downstream validator can see it.
#[test]
fn master_playlist_rejects_a_stream_inf_without_its_uri_line() {
    use broadcast_hls::Error;

    // Two STREAM-INF tags with only one URI line: the first variant's URI is
    // missing. Before the fix this parsed `Ok` with a single variant, so the
    // first one vanished without a trace.
    let truncated = "#EXTM3U\n\
#EXT-X-STREAM-INF:BANDWIDTH=1000,CODECS=\"avc1.640020\"\n\
#EXT-X-STREAM-INF:BANDWIDTH=2000,CODECS=\"avc1.640021\"\n\
v2.m3u8\n";
    let err = MasterPlaylist::parse(truncated, &crate::support::limits())
        .expect_err("a second STREAM-INF before the first URI must error");
    assert!(matches!(err, Error::HlsParse { .. }), "got {err:?}");

    // ...and a trailing one with no URI at all (also the truncation case).
    let dangling = "#EXTM3U\n\
#EXT-X-STREAM-INF:BANDWIDTH=1000,CODECS=\"avc1.640020\"\n";
    let err = MasterPlaylist::parse(dangling, &crate::support::limits())
        .expect_err("a dangling STREAM-INF must error");
    assert!(matches!(err, Error::HlsParse { .. }), "got {err:?}");

    // The well-formed shape still parses, with both variants.
    let ok = "#EXTM3U\n\
#EXT-X-STREAM-INF:BANDWIDTH=1000,CODECS=\"avc1.640020\"\n\
v1.m3u8\n\
#EXT-X-STREAM-INF:BANDWIDTH=2000,CODECS=\"avc1.640021\"\n\
v2.m3u8\n";
    let mpl = MasterPlaylist::parse(ok, &crate::support::limits())
        .expect("well-formed master must parse");
    assert_eq!(mpl.variants.len(), 2);
}

/// Audit BH-W11 (issue #1111): the `#EXTINF` title (the text after the
/// duration's comma, RFC 8216bis §4.4.4.1) is part of the tag and must
/// survive the round trip — it used to be split off and discarded.
#[test]
fn extinf_title_round_trips() {
    let src = "#EXTM3U\n\
#EXT-X-VERSION:3\n\
#EXT-X-TARGETDURATION:6\n\
#EXT-X-MEDIA-SEQUENCE:0\n\
#EXTINF:6,Chapter 1\n\
s0.m4s\n\
#EXTINF:6,\n\
s1.m4s\n\
#EXT-X-ENDLIST\n";
    let pl = MediaPlaylist::parse(src, &crate::support::limits()).expect("must parse");
    assert_eq!(pl.segments[0].title.as_deref(), Some("Chapter 1"));
    assert_eq!(pl.segments[1].title, None, "no title after the bare comma");
    let out = pl.to_m3u8().unwrap();
    assert_eq!(out, src, "the title must round-trip byte-exactly");
    assert_eq!(
        MediaPlaylist::parse(&out, &crate::support::limits()).expect("re-parse"),
        pl
    );

    // A title is a free-form string on the line, so a CR/LF in it would
    // split the tag — rejected like any other quoted-string (BH-W7).
    let pl = MediaPlaylist {
        target_duration: 6,
        segments: vec![MediaSegment {
            uri: "s.m4s".into(),
            duration: DecimalSeconds::new(6.0).unwrap(),
            title: Some("a\n#EXT-X-ENDLIST".to_string()),
            ..Default::default()
        }],
        ..Default::default()
    };
    assert!(matches!(
        pl.to_m3u8(),
        Err(broadcast_hls::Error::InvalidQuotedString { .. })
    ));
}

const LL_OPEN_DISCONTINUITY: &str = "#EXTM3U\n\
#EXT-X-VERSION:9\n\
#EXT-X-TARGETDURATION:4\n\
#EXT-X-MEDIA-SEQUENCE:100\n\
#EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=YES,PART-HOLD-BACK=1.5\n\
#EXT-X-PART-INF:PART-TARGET=0.5\n\
#EXT-X-MAP:URI=\"init.mp4\"\n\
#EXT-X-PART:DURATION=0.5,URI=\"s100.0.mp4\",INDEPENDENT=YES\n\
#EXTINF:4,\n\
s100.mp4\n\
#EXT-X-DISCONTINUITY\n\
#EXT-X-PART:DURATION=0.5,URI=\"s101.0.mp4\",INDEPENDENT=YES\n";

#[test]
fn discontinuity_before_the_open_segment_survives_a_round_trip() {
    let pl = MediaPlaylist::parse(LL_OPEN_DISCONTINUITY, &crate::support::limits()).unwrap();
    assert!(pl.open_segment.is_some());
    let out = pl.to_m3u8().unwrap();
    assert_eq!(out, LL_OPEN_DISCONTINUITY);
    let disc = out.matches("#EXT-X-DISCONTINUITY\n").count();
    assert_eq!(
        disc, 1,
        "EXT-X-DISCONTINUITY preceding the live-edge parts was dropped; rendered:\n{out}"
    );
}

#[test]
fn a_stream_inf_group_with_no_ext_x_media_round_trips_byte_identical() {
    let src = "#EXTM3U\n\
#EXT-X-STREAM-INF:BANDWIDTH=1000,AUDIO=\"aud\"\n\
v.m3u8\n";
    let pl = MasterPlaylist::parse(src, &crate::support::limits()).unwrap();
    assert_eq!(pl.to_m3u8().unwrap(), src);
    assert_eq!(
        pl.dangling_group_references(),
        vec![(broadcast_hls::MediaType::Audio, "aud".to_string())]
    );
}

/// Audit 21 finding 43 (issue #2938): a group reference is only satisfied by
/// an `#EXT-X-MEDIA` of the SAME TYPE with the SAME GROUP-ID, and
/// `CLOSED-CAPTIONS=NONE` is not a group at all.
#[test]
fn dangling_group_references_require_a_matching_type_and_group_id() {
    use broadcast_hls::MediaType;

    let wrong_type = "#EXTM3U\n\
#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"a\",NAME=\"s\",URI=\"s.m3u8\"\n\
#EXT-X-STREAM-INF:BANDWIDTH=1000,AUDIO=\"a\"\n\
v.m3u8\n";
    assert_eq!(
        MasterPlaylist::parse(wrong_type, &crate::support::limits())
            .unwrap()
            .dangling_group_references(),
        vec![(MediaType::Audio, "a".to_string())],
        "a SUBTITLES group named \"a\" must not satisfy an AUDIO reference"
    );

    let closed_captions = "#EXTM3U\n\
#EXT-X-STREAM-INF:BANDWIDTH=1000,CLOSED-CAPTIONS=\"cc\"\n\
v.m3u8\n";
    assert_eq!(
        MasterPlaylist::parse(closed_captions, &crate::support::limits())
            .unwrap()
            .dangling_group_references(),
        vec![(MediaType::ClosedCaptions, "cc".to_string())]
    );

    let matching = "#EXTM3U\n\
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",NAME=\"n\"\n\
#EXT-X-MEDIA:TYPE=CLOSED-CAPTIONS,GROUP-ID=\"cc\",NAME=\"cc1\",INSTREAM-ID=\"CC1\"\n\
#EXT-X-STREAM-INF:BANDWIDTH=1000,AUDIO=\"a\",CLOSED-CAPTIONS=\"cc\"\n\
v.m3u8\n";
    assert_eq!(
        MasterPlaylist::parse(matching, &crate::support::limits())
            .unwrap()
            .dangling_group_references(),
        Vec::new(),
        "matching TYPE+GROUP-ID references are not dangling"
    );

    let none = "#EXTM3U\n\
#EXT-X-STREAM-INF:BANDWIDTH=1000,CLOSED-CAPTIONS=NONE\n\
v.m3u8\n";
    assert_eq!(
        MasterPlaylist::parse(none, &crate::support::limits())
            .unwrap()
            .dangling_group_references(),
        Vec::new(),
        "CLOSED-CAPTIONS=NONE names no group"
    );
}

fn segment(uri: &str) -> MediaSegment {
    MediaSegment {
        uri: uri.to_string(),
        duration: DecimalSeconds::new(4.0).unwrap(),
        ..Default::default()
    }
}

/// Audit 21 finding 43 (issue #2938): the init-change detector needs a
/// preceding entry to compare against, so a two-entry list where the init
/// changes is still marked, and a one-entry list is a no-op.
#[test]
fn mark_init_discontinuities_marks_every_init_change_including_a_two_entry_list() {
    use broadcast_hls::mark_init_discontinuities;

    let a = b"moov_a" as &[u8];
    let b = b"moov_b" as &[u8];

    let mut s0 = segment("s0.m4s");
    let mut s1 = segment("s1.m4s");
    let mut entries: Vec<(&[u8], &mut MediaSegment)> = vec![(a, &mut s0), (b, &mut s1)];
    mark_init_discontinuities(&mut entries);
    assert!(
        !entries[0].1.discontinuous,
        "the first entry has no context"
    );
    assert!(
        entries[1].1.discontinuous,
        "the init changed, so the second entry starts a new discontinuity sequence"
    );

    let mut s0 = segment("s0.m4s");
    let mut s1 = segment("s1.m4s");
    let mut s2 = segment("s2.m4s");
    let mut s3 = segment("s3.m4s");
    let mut entries: Vec<(&[u8], &mut MediaSegment)> =
        vec![(a, &mut s0), (a, &mut s1), (b, &mut s2), (b, &mut s3)];
    mark_init_discontinuities(&mut entries);
    let marks: Vec<bool> = entries.iter().map(|(_, s)| s.discontinuous).collect();
    assert_eq!(marks, [false, false, true, false]);

    let mut only = segment("s0.m4s");
    let mut entries: Vec<(&[u8], &mut MediaSegment)> = vec![(a, &mut only)];
    mark_init_discontinuities(&mut entries);
    assert!(!entries[0].1.discontinuous);

    let mut entries: Vec<(&[u8], &mut MediaSegment)> = Vec::new();
    mark_init_discontinuities(&mut entries);
}

/// Audit 21 finding 43 (issue #2938): a UTF-8 BOM is stripped on the FIRST
/// line only (RFC 8216 §4.1 assumes UTF-8 without a BOM anywhere; a BOM on
/// any later line makes that line a URI, not a tag).
#[test]
fn a_utf8_bom_is_stripped_only_at_the_start_of_the_playlist() {
    let media = "\u{feff}#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXTINF:4,\nseg0.ts\n";
    let pl =
        MediaPlaylist::parse(media, &crate::support::limits()).expect("a leading BOM is tolerated");
    assert_eq!(pl.segments.len(), 1);
    assert_eq!(pl.segments[0].uri, "seg0.ts");

    let media_late = "#EXTM3U\n\u{feff}#EXTINF:4,\nseg0.ts\n";
    assert!(
        MediaPlaylist::parse(media_late, &crate::support::limits()).is_err(),
        "a BOM on line 2 must not be stripped"
    );

    let master = "\u{feff}#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1000\nv.m3u8\n";
    let pl = MasterPlaylist::parse(master, &crate::support::limits())
        .expect("a leading BOM is tolerated");
    assert_eq!(pl.variants.len(), 1);
    assert_eq!(pl.variants[0].uri, "v.m3u8");

    let master_late = "#EXTM3U\n\u{feff}#EXT-X-STREAM-INF:BANDWIDTH=1000\nv.m3u8\n";
    assert!(
        MasterPlaylist::parse(master_late, &crate::support::limits()).is_err(),
        "a BOM on line 2 must not be stripped"
    );
}

/// Audit 21 finding 43 (issue #2938): the attribute-list tokenizer's
/// end-of-input boundaries — a trailing comma, a trailing space and a
/// value-less name at EOF — are pinned to their exact result.
#[test]
fn attribute_list_end_of_input_boundaries() {
    use broadcast_hls::parse_attribute_list;

    let (map, quoted) = parse_attribute_list("A=1,B=\"x\",C=3");
    let pairs: Vec<(String, String)> = map.into_iter().collect();
    assert_eq!(
        pairs,
        vec![
            ("A".to_string(), "1".to_string()),
            ("B".to_string(), "x".to_string()),
            ("C".to_string(), "3".to_string()),
        ]
    );
    let quoted: Vec<String> = quoted.into_iter().collect();
    assert_eq!(quoted, vec!["B".to_string()]);

    let (map, quoted) = parse_attribute_list("A=1,");
    assert_eq!(
        map.iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect::<Vec<_>>(),
        vec![("A", "1")]
    );
    assert!(quoted.is_empty());

    let (map, _) = parse_attribute_list("A=1 ");
    assert_eq!(
        map.iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect::<Vec<_>>(),
        vec![("A", "1 ")],
        "a bare value runs to the next comma (or end of input)"
    );

    let (map, quoted) = parse_attribute_list("A=");
    assert_eq!(
        map.iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect::<Vec<_>>(),
        vec![("A", "")]
    );
    assert!(quoted.is_empty());

    let (map, _) = parse_attribute_list("");
    assert!(map.is_empty());

    let (map, _) = parse_attribute_list("A=1,B");
    assert_eq!(
        map.iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect::<Vec<_>>(),
        vec![("A", "1")],
        "a trailing name with no '=' is not an attribute"
    );

    let (map, _) = parse_attribute_list(" , A=1 , ");
    assert_eq!(
        map.iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect::<Vec<_>>(),
        vec![("A", "1 ")],
        "leading/separator commas and spaces are skipped"
    );
}

/// Audit 21 finding 43 (issue #2938): a negative zero offset renders
/// unsigned (`0`, not `-0`), while a genuinely negative offset keeps its
/// sign and value.
#[test]
fn signed_seconds_render_without_a_negative_zero() {
    let text = "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-START:TIME-OFFSET=-0\n\
#EXTINF:4,\nseg0.ts\n";
    let pl = MediaPlaylist::parse(text, &crate::support::limits()).unwrap();
    let out = pl.to_m3u8().unwrap();
    assert!(
        out.contains("#EXT-X-START:TIME-OFFSET=0\n"),
        "negative zero must render as 0, got:\n{out}"
    );

    let text = "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-START:TIME-OFFSET=-0.5\n\
#EXTINF:4,\nseg0.ts\n";
    let pl = MediaPlaylist::parse(text, &crate::support::limits()).unwrap();
    let out = pl.to_m3u8().unwrap();
    assert!(
        out.contains("#EXT-X-START:TIME-OFFSET=-0.5\n"),
        "got:\n{out}"
    );
}

/// Audit 21 finding 43 (issue #2938): every character a bare attribute value
/// may not contain is rejected on its own, and an unrecognized attribute
/// whose value needs quoting is quoted.
#[test]
fn attr_value_rejects_each_forbidden_character_and_for_attr_quotes_them() {
    use broadcast_hls::AttrValue;

    for bad in ["a,b", "a\"b", "a\rb", "a\nb", "a b"] {
        assert!(
            matches!(
                AttrValue::bare(bad),
                Err(Error::InvalidAttrValue { kind, .. }) if kind == "a bare value"
            ),
            "{bad:?} must not be accepted as a bare value"
        );
    }
    for quoted_char in ["a,b", "a b"] {
        assert!(
            AttrValue::for_attr("X-UNRECOGNIZED", quoted_char)
                .unwrap()
                .is_quoted(),
            "{quoted_char:?} needs quoting"
        );
    }
    for unrepresentable in ["a\"b", "a\rb", "a\nb"] {
        assert!(
            AttrValue::for_attr("X-UNRECOGNIZED", unrepresentable).is_err(),
            "{unrepresentable:?} cannot be a quoted-string (RFC 8216bis §4.2)"
        );
    }
    assert!(!AttrValue::bare("identity").unwrap().is_quoted());
    assert!(
        AttrValue::for_attr("X-UNRECOGNIZED", "")
            .unwrap()
            .is_quoted(),
        "an empty value renders quoted"
    );
    assert!(
        !AttrValue::for_attr("X-UNRECOGNIZED", "plain")
            .unwrap()
            .is_quoted()
    );
}

#[test]
fn a_repeated_low_latency_tag_keeps_one_attribute_per_name() {
    let text = "#EXTM3U\n#EXT-X-TARGETDURATION:3\n\
#EXT-X-SERVER-CONTROL:C1\0\0\0\0TS=0,\n\
#EXT-X-SERVER-CONTROL:C1\0\0\0\0TS=1\n\
#EXT-X-PART-INF:PART-TARGET=1,X-A=1\n\
#EXT-X-PART-INF:X-A=2\n";
    let parsed = MediaPlaylist::parse(text, &crate::support::limits()).expect("parses");
    let rendered = parsed.to_m3u8().expect("renders");
    let again = MediaPlaylist::parse(&rendered, &crate::support::limits()).expect("parses back");
    let low_latency = parsed.low_latency.expect("low latency");
    let reread = again.low_latency.expect("low latency");
    assert_eq!(low_latency.sc_extra_attrs.len(), 1);
    assert_eq!(low_latency.pi_extra_attrs.len(), 1);
    assert_eq!(reread.sc_extra_attrs, low_latency.sc_extra_attrs);
    assert_eq!(reread.pi_extra_attrs, low_latency.pi_extra_attrs);
}

#[test]
fn a_second_ext_x_version_is_parsed_and_reported() {
    let media = "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:4\n\
#EXT-X-VERSION:6\n#EXTINF:4,\ns0.ts\n";
    let parsed = MediaPlaylist::parse(media, &crate::support::limits()).expect("still parsed");
    assert_eq!(parsed.version, 6);
    let kinds: Vec<_> = parsed.diagnostics.iter().map(|d| d.kind).collect();
    assert_eq!(
        kinds,
        vec![broadcast_hls::ParseDiagnosticKind::DuplicateVersion],
        "{:?}",
        parsed.diagnostics
    );
    assert_eq!(parsed.diagnostics[0].line_no, 4);
    assert_eq!(parsed.diagnostics[0].line, "#EXT-X-VERSION:6");

    let master = "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-VERSION:4\n\
#EXT-X-STREAM-INF:BANDWIDTH=1\nv.m3u8\n";
    let (parsed, diagnostics) =
        broadcast_hls::MasterPlaylist::parse_with_diagnostics(master, &crate::support::limits())
            .expect("still parsed");
    assert_eq!(parsed.version, 4);
    let kinds: Vec<_> = diagnostics.iter().map(|d| d.kind).collect();
    assert_eq!(
        kinds,
        vec![broadcast_hls::ParseDiagnosticKind::DuplicateVersion]
    );
    assert_eq!(diagnostics[0].line_no, 3);
}

#[test]
fn one_ext_x_version_reports_nothing() {
    let media = "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:4\n#EXTINF:4,\ns0.ts\n";
    let parsed = MediaPlaylist::parse(media, &crate::support::limits()).unwrap();
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
}
