//! Regression tests for audit issue #1485 items 17-19: strict `INSTREAM-ID`
//! grammar, render-time `INSTREAM-ID` validation, and the RFC 8216bis
//! §4.2 / §4.3.2.4 / §4.4.6.1.1 attribute and Rendition Group rules.

use broadcast_hls::{InstreamId, MasterPlaylist, MediaPlaylist};

fn master(media: &str) -> String {
    format!("#EXTM3U\n{media}\n#EXT-X-STREAM-INF:BANDWIDTH=1\nv.m3u8\n")
}

const CC: &str = "#EXT-X-MEDIA:TYPE=CLOSED-CAPTIONS,GROUP-ID=\"g\",NAME=\"n\"";

#[test]
fn instream_id_strict_grammar_rejects_signs_and_leading_zeros() {
    for bad in [
        "CC01",
        "CC+1",
        "SERVICE+9",
        "SERVICE09",
        "CC",
        "SERVICE",
        "CC1 ",
        "CC 1",
    ] {
        let r = InstreamId::parse_closed_captions(bad);
        assert!(
            matches!(r, Err(broadcast_hls::Error::InvalidInstreamId { .. })),
            "{bad:?} must be rejected, got {r:?}"
        );
    }
    assert_eq!(
        InstreamId::parse_closed_captions("CC1").unwrap(),
        InstreamId::Cc(1)
    );
    assert_eq!(
        InstreamId::parse_closed_captions("SERVICE63").unwrap(),
        InstreamId::Service(63)
    );
}

fn render_with(id: InstreamId, media_type: &str) -> Result<String, broadcast_hls::Error> {
    let line = if media_type == "CLOSED-CAPTIONS" {
        format!("{CC},INSTREAM-ID=\"CC1\"")
    } else {
        format!("#EXT-X-MEDIA:TYPE={media_type},GROUP-ID=\"g\",NAME=\"n\",URI=\"a.m3u8\"")
    };
    let mut p = MasterPlaylist::parse(&master(&line), &crate::support::limits()).unwrap();
    p.media[0].instream_id = Some(id);
    p.to_m3u8()
}

#[test]
fn render_rejects_out_of_range_cc_and_service() {
    for id in [
        InstreamId::Cc(0),
        InstreamId::Cc(5),
        InstreamId::Cc(9),
        InstreamId::Service(0),
        InstreamId::Service(64),
        InstreamId::Service(200),
    ] {
        let r = render_with(id.clone(), "CLOSED-CAPTIONS");
        assert!(
            matches!(r, Err(broadcast_hls::Error::InvalidInstreamId { .. })),
            "{id:?} must not render, got {r:?}"
        );
    }
    assert!(render_with(InstreamId::Cc(4), "CLOSED-CAPTIONS").is_ok());
    assert!(render_with(InstreamId::Service(63), "CLOSED-CAPTIONS").is_ok());
}

#[test]
fn render_rejects_other_on_closed_captions_and_cc_on_other_types() {
    let r = render_with(InstreamId::Other("x".into()), "CLOSED-CAPTIONS");
    assert!(
        matches!(r, Err(broadcast_hls::Error::InstreamIdTypeMismatch { .. })),
        "Other on CLOSED-CAPTIONS must not render, got {r:?}"
    );
    let r = render_with(InstreamId::Cc(1), "AUDIO");
    assert!(
        matches!(r, Err(broadcast_hls::Error::InstreamIdTypeMismatch { .. })),
        "Cc(1) on AUDIO re-parses as Other, got {r:?}"
    );
    let r = render_with(InstreamId::Service(1), "AUDIO");
    assert!(
        matches!(r, Err(broadcast_hls::Error::InstreamIdTypeMismatch { .. })),
        "Service(1) on AUDIO must not render, got {r:?}"
    );
    assert!(render_with(InstreamId::Other("x".into()), "AUDIO").is_ok());
}

#[test]
fn same_group_id_different_type_is_a_different_group() {
    let text = master(
        "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",NAME=\"1\",DEFAULT=YES,AUTOSELECT=YES\n\
         #EXT-X-MEDIA:TYPE=VIDEO,GROUP-ID=\"a\",NAME=\"1\",DEFAULT=YES,AUTOSELECT=YES\n\
         #EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"b\",NAME=\"1\",DEFAULT=YES,AUTOSELECT=YES",
    );
    let p = MasterPlaylist::parse(&text, &crate::support::limits()).unwrap();
    assert_eq!(
        p.to_m3u8().unwrap(),
        MasterPlaylist::parse(&p.to_m3u8().unwrap(), &crate::support::limits())
            .unwrap()
            .to_m3u8()
            .unwrap()
    );
}

#[test]
fn group_rules_enforced_on_render() {
    let base = master(
        "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",NAME=\"1\",DEFAULT=YES,AUTOSELECT=YES\n\
         #EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",NAME=\"2\"",
    );
    let mut p = MasterPlaylist::parse(&base, &crate::support::limits()).unwrap();
    p.media[1].default = true;
    p.media[1].autoselect = true;
    let r = p.to_m3u8();
    assert!(
        matches!(r, Err(broadcast_hls::Error::DuplicateDefaultInGroup { .. })),
        "two DEFAULT=YES must not render, got {r:?}"
    );
    let mut p = MasterPlaylist::parse(&base, &crate::support::limits()).unwrap();
    p.media[1].name = "1".into();
    let r = p.to_m3u8();
    assert!(
        matches!(r, Err(broadcast_hls::Error::DuplicateNameInGroup { .. })),
        "duplicate NAME must not render, got {r:?}"
    );
}

#[test]
fn boolean_attributes_accept_only_exact_yes_and_no() {
    for attr in [
        "DEFAULT=yes",
        "DEFAULT=TRUE",
        "DEFAULT=Yes",
        "AUTOSELECT=maybe",
        "AUTOSELECT=no",
        "FORCED=yes",
        "FORCED=1",
    ] {
        let text = master(&format!(
            "#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"g\",NAME=\"n\",URI=\"s.m3u8\",{attr}"
        ));
        let r = MasterPlaylist::parse(&text, &crate::support::limits());
        assert!(
            matches!(r, Err(broadcast_hls::Error::InvalidYesNo { .. })),
            "{attr} must be rejected, got {r:?}"
        );
    }
    let ok = master(
        "#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"g\",NAME=\"n\",URI=\"s.m3u8\",DEFAULT=NO,AUTOSELECT=YES,FORCED=YES",
    );
    let p = MasterPlaylist::parse(&ok, &crate::support::limits()).unwrap();
    assert!(!p.media[0].default && p.media[0].autoselect && p.media[0].forced);
}

const IV_HEX: &str = "000102030405060708090a0b0c0d0e0f";

fn session_key(iv: &str) -> String {
    master(&format!(
        "#EXT-X-SESSION-KEY:METHOD=AES-128,URI=\"k.bin\",IV={iv}"
    ))
}

fn segment_key_playlist(iv: &str) -> String {
    format!(
        "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-KEY:METHOD=AES-128,URI=\"k.bin\",IV={iv}\n#EXTINF:4,\ns.ts\n#EXT-X-ENDLIST\n"
    )
}

#[test]
fn iv_requires_hex_prefix() {
    let r = MasterPlaylist::parse(&session_key(IV_HEX), &crate::support::limits());
    assert!(
        matches!(r, Err(broadcast_hls::Error::InvalidIv { .. })),
        "session-key IV without 0x must be rejected, got {r:?}"
    );
    let r = MediaPlaylist::parse(&segment_key_playlist(IV_HEX), &crate::support::limits())
        .and_then(|p| p.segment_keys().map(|_| ()));
    assert!(
        matches!(r, Err(broadcast_hls::Error::InvalidIv { .. })),
        "segment-key IV without 0x must be rejected, got {r:?}"
    );
    for prefix in ["0x", "0X"] {
        assert!(
            MasterPlaylist::parse(
                &session_key(&format!("{prefix}{IV_HEX}")),
                &crate::support::limits()
            )
            .is_ok()
        );
        let p = MediaPlaylist::parse(
            &segment_key_playlist(&format!("{prefix}{IV_HEX}")),
            &crate::support::limits(),
        )
        .unwrap();
        assert!(p.segment_keys().is_ok());
    }
}

#[test]
fn unterminated_quoted_string_rejected() {
    let r = MasterPlaylist::parse(
        &master("#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"g\",NAME=\"n\",LANGUAGE=\"en"),
        &crate::support::limits(),
    );
    assert!(
        matches!(
            r,
            Err(broadcast_hls::Error::UnterminatedQuotedString { .. })
        ),
        "unterminated quote, got {r:?}"
    );
    let r = MasterPlaylist::parse(
        &master("#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"g\",NAME=\"n"),
        &crate::support::limits(),
    );
    assert!(
        matches!(
            r,
            Err(broadcast_hls::Error::UnterminatedQuotedString { .. })
        ),
        "unterminated quote at end, got {r:?}"
    );
}

#[test]
fn duplicate_attribute_names_rejected() {
    let r = MasterPlaylist::parse(
        &master("#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"g\",NAME=\"n\",NAME=\"m\""),
        &crate::support::limits(),
    );
    assert!(
        matches!(r, Err(broadcast_hls::Error::DuplicateAttribute { .. })),
        "duplicate NAME attribute, got {r:?}"
    );
}

#[test]
fn rejections_carry_their_typed_error() {
    use broadcast_hls::{Error, MediaType, parse_attribute_list_strict};

    assert!(matches!(
        InstreamId::parse_closed_captions("CC01"),
        Err(Error::InvalidInstreamId { value, .. }) if value == "CC01"
    ));
    assert!(matches!(
        render_with(InstreamId::Cc(9), "CLOSED-CAPTIONS"),
        Err(Error::InvalidInstreamId { value, .. }) if value == "CC9"
    ));
    assert!(matches!(
        render_with(InstreamId::Cc(1), "AUDIO"),
        Err(Error::InstreamIdTypeMismatch {
            media_type: MediaType::Audio,
            ..
        })
    ));
    assert!(matches!(
        MasterPlaylist::parse(&master(
            "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",NAME=\"1\",DEFAULT=YES,AUTOSELECT=YES\n\
             #EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",NAME=\"2\",DEFAULT=YES,AUTOSELECT=YES"
        ), &crate::support::limits()),
        Err(Error::DuplicateDefaultInGroup { media_type: MediaType::Audio, group_id, .. }) if group_id == "a"
    ));
    assert!(matches!(
        MasterPlaylist::parse(&master(
            "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",NAME=\"s\"\n\
             #EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",NAME=\"s\""
        ), &crate::support::limits()),
        Err(Error::DuplicateNameInGroup { name, .. }) if name == "s"
    ));
    assert!(matches!(
        MasterPlaylist::parse(&master(
            "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",NAME=\"s\",DEFAULT=yes"
        ), &crate::support::limits()),
        Err(Error::InvalidYesNo { attribute: "DEFAULT", value, .. }) if value == "yes"
    ));
    assert!(matches!(
        MasterPlaylist::parse(&session_key(IV_HEX), &crate::support::limits()),
        Err(Error::InvalidIv { .. })
    ));
    assert!(matches!(
        parse_attribute_list_strict("A=\"x"),
        Err(Error::UnterminatedQuotedString { .. })
    ));
    assert!(matches!(
        parse_attribute_list_strict("A=1,A=2"),
        Err(Error::DuplicateAttribute { name, .. }) if name == "A"
    ));
}

#[test]
fn strict_tokenizer_matches_lenient_on_well_formed_input() {
    use broadcast_hls::{parse_attribute_list, parse_attribute_list_strict};
    let text = "ID=\"a,b\",DURATION=1.5,X-BARE=plain";
    assert_eq!(
        parse_attribute_list_strict(text).unwrap(),
        parse_attribute_list(text)
    );
}
