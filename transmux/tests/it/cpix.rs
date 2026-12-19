//! CPIX → CENC conversion: usage-rule selection and an external decryption
//! oracle over `fixtures/mp4/cenc-interop/src-avc.mp4`.
//!
//! Expected key ids and key values come from the published DASH-IF CPIX test
//! vectors' `Readme.md` and `Complex.xml` rule text, reached only through
//! `test-fixtures::private`.

#![cfg(feature = "cpix")]

use broadcast_core::cenc::CencScheme;
use broadcast_cpix::{DeliveryKeys, Limits, Profile, TrustedTransport, parse_str};
use std::process::Command;
use test_fixtures::process::{
    REQUIRE_EXTERNAL_TOOLS, output_bounded, require_tool, require_tool_probed, tool,
    tool_available, tool_available_lenient,
};
use test_harness::collect::{CollectMode, media_from_mp4};
use transmux::cenc_segment::protect_init_segment;
use transmux::cpix::{TrackFacts, key_map, plan, plan_from_keys};
use transmux::{CencEncryptStage, EncryptConfig, Error, IvGen, SubsamplePolicy};

const VIDEO_KEY: &str = "a466cdfd-e556-4b1d-8098-c1a4aa78997a";
const AUDIO_KEY: &str = "b4c3188b-eddd-453d-9bc2-1cbca7566239";
const ORACLE_KID: &str = "bd5adf51-cf04-410f-aac3-ec63a69e929e";
// `private/fixtures/cpix/test-vectors/Readme.md` line 23 ("EncryptedContentKeys"):
// "3rWoHYasQubO6HbJGrGtLw== with ID bd5adf51-cf04-410f-aac3-ec63a69e929e."
// This published value is the *external tool* key, never our decryption result.
const ORACLE_KEY_B64: &str = "3rWoHYasQubO6HbJGrGtLw==";
const LABELS_KID: &str = "ba6c62d6-4a49-4aa4-8869-ce4d2727a2b5";
const LABELS_OTHER_KID: &str = "37e3de05-9a3b-4c69-8970-63c17a95e0b7";
const TOOL_DEADLINE: std::time::Duration = std::time::Duration::from_secs(60);

fn limits() -> Limits {
    Limits::for_profile(Profile::Server)
        .with_max_keys(256)
        .with_max_rules(512)
        .with_max_drm_systems(256)
        .with_max_signatures(256)
}

fn xml_limits() -> broadcast_common::xml_chars::XmlLimits {
    limits().xml
}

/// `Some(text)` for a private CPIX vector, `None` after the loud skip line
/// when the private tier is unavailable.
fn vector(name: &str) -> Option<String> {
    let path = test_fixtures::require(&format!("cpix/test-vectors/{name}"), "transmux cpix")?;
    Some(std::fs::read_to_string(path).expect("read CPIX vector"))
}

fn complex() -> Option<broadcast_cpix::CpixDocument> {
    Some(parse_str(&vector("Complex.xml")?, &limits()).expect("parse Complex.xml"))
}

fn fake_keys(doc: &broadcast_cpix::CpixDocument) -> Vec<broadcast_cpix::DecryptedKey> {
    doc.content_keys()
        .iter()
        .map(|key| {
            broadcast_cpix::DecryptedKey::new(
                key.kid,
                broadcast_cpix::KeyBytes::new(&[0x22; 16]).unwrap(),
            )
        })
        .collect()
}

fn kid_text(kid: [u8; 16]) -> String {
    broadcast_cpix::KeyId::from_bytes(kid).to_string()
}

fn kid_bytes(text: &str) -> [u8; 16] {
    *broadcast_cpix::KeyId::try_from(text).unwrap().as_bytes()
}

fn published_clear_keys(doc: &broadcast_cpix::CpixDocument) -> Vec<broadcast_cpix::DecryptedKey> {
    doc.content_keys()
        .iter()
        .map(|entry| {
            // The two published KeyRotation vectors carry clear `pskc:PlainValue`
            // key values in the vector text itself (see `private/fixtures/cpix/PROVENANCE.md`
            // lines 17-18); no decryption or invented key is involved.
            let bytes = match entry.data.secret.as_ref().unwrap() {
                broadcast_cpix::model::SecretValue::Plain { value } => value.as_bytes(),
                other => panic!("expected published PlainValue, got {other:?}"),
            };
            broadcast_cpix::DecryptedKey::new(
                entry.kid,
                broadcast_cpix::KeyBytes::new(bytes).expect("16-byte published key"),
            )
        })
        .collect()
}

#[test]
fn complex_usage_rules_select_video_at_both_bitrates_and_audio() {
    let Some(doc) = complex() else { return };
    let keys = fake_keys(&doc);
    let expected_video = broadcast_cpix::KeyId::try_from(VIDEO_KEY).unwrap();
    let expected_audio = broadcast_cpix::KeyId::try_from(AUDIO_KEY).unwrap();
    for bitrate in [4_000_000, 20_000_000] {
        let facts = TrackFacts::new(true)
            .with_bitrate(bitrate)
            .with_fps(25)
            .with_pixels(2_073_600)
            .with_hdr(true)
            .with_wcg(false)
            .with_labels(vec!["EncryptedStream".into()]);
        let result = plan_from_keys(&doc, &keys, &[facts], &xml_limits()).expect("video selection");
        assert_eq!(
            result.tracks[0].kid,
            *expected_video.as_bytes(),
            "Complex.xml VideoFilter: [1000, 2073600] HDR or [1000, 16777216] SDR, BitrateFilter 1k..5M or 10M..32M"
        );
        assert_eq!(
            result.tracks[0].scheme, None,
            "Complex.xml has no commonEncryptionScheme: the caller chooses"
        );
    }
    for (channels, bitrate) in [(2, 2_000_000), (8, 20_000_000)] {
        let facts = TrackFacts::new(false)
            .with_channels(channels)
            .with_bitrate(bitrate)
            .with_labels(vec!["EncryptedStream".into()]);
        let result = plan_from_keys(&doc, &keys, &[facts], &xml_limits()).expect("audio selection");
        assert_eq!(
            result.tracks[0].kid,
            *expected_audio.as_bytes(),
            "Complex.xml AudioFilter: 1..2 or 8..10 channels, BitrateFilter 1k..5M or 10M..32M"
        );
    }
    let all = key_map(&keys).unwrap();
    assert!(
        doc.content_keys()
            .iter()
            .all(|key| all.get(key.kid.as_bytes()).is_some())
    );
}

#[test]
fn complex_pssh_is_parsed_from_content_protection_data() {
    let Some(doc) = complex() else { return };
    let keys = fake_keys(&doc);
    let facts = TrackFacts::new(false)
        .with_channels(2)
        .with_bitrate(2_000_000)
        .with_labels(vec!["EncryptedStream".into()]);
    let result = plan_from_keys(&doc, &keys, &[facts], &xml_limits()).unwrap();
    assert_eq!(
        result.tracks[0].kid,
        *broadcast_cpix::KeyId::try_from(AUDIO_KEY)
            .unwrap()
            .as_bytes()
    );
    let widevine = result.tracks[0]
        .pssh
        .iter()
        .find(|box_| {
            box_.system_id
                == *broadcast_cpix::KeyId::try_from("edef8ba9-79d6-4ace-a3c8-27dcd51d21ed")
                    .unwrap()
                    .as_bytes()
        })
        .expect("Widevine pssh in ContentProtectionData");
    assert_eq!(
        widevine.system_id,
        *broadcast_cpix::KeyId::try_from("edef8ba9-79d6-4ace-a3c8-27dcd51d21ed")
            .unwrap()
            .as_bytes()
    );
    assert!(!widevine.data.is_empty());
    assert_eq!(widevine.to_vec().unwrap()[4..8], *b"pssh");
}

#[test]
fn nested_cenc_pssh_in_protection_data_matches_published_complex_bytes() {
    // The published Complex.xml Widevine `ContentProtectionData` is rewritten
    // only by wrapping its `cenc:pssh` in a foreign-namespace element. The
    // expected pssh bytes remain the independent published oracle.
    const WRAPPER: &str = "PHBzc2ggeG1sbnM9InVybjptcGVnOmNlbmM6MjAxMyI+QUFBQU9IQnpjMmdBQUFBQTdlK0xxWG5XU3M2anlDZmMxUjBoN1FBQUFCZ1NFTFRER0l2dDNVVTltOEljdktkV1lqbEk0OXlWbXdZPTwvcHNzaD4=";
    const ORACLE_HEX: &str = "000000387073736800000000edef8ba979d64acea3c827dcd51d21ed000000181210b4c3188beddd453d9bc21cbca756623948e3dc959b06";
    let original = broadcast_common::base64::base64_decode_strict(WRAPPER).unwrap();
    let original = std::str::from_utf8(&original).unwrap();
    let nested = original
        .replace("<pssh ", "<wrapper xmlns=\"urn:example:wrapper\"><pssh ")
        .replace("</pssh>", "</pssh></wrapper>");
    assert_ne!(original, nested);
    let Some(complex_text) = vector("Complex.xml") else {
        return;
    };
    let text = complex_text.replace(
        WRAPPER,
        &broadcast_common::base64::base64_encode(nested.as_bytes()),
    );
    assert_ne!(text, complex_text);
    let doc = parse_str(&text, &limits()).expect("parse edited Complex.xml");
    let keys = fake_keys(&doc);
    let facts = TrackFacts::new(false)
        .with_channels(2)
        .with_bitrate(2_000_000)
        .with_labels(vec!["EncryptedStream".into()]);
    let result = plan_from_keys(&doc, &keys, &[facts], &xml_limits()).unwrap();
    let widevine = result.tracks[0]
        .pssh
        .iter()
        .find(|box_| {
            box_.system_id
                == *broadcast_cpix::KeyId::try_from("edef8ba9-79d6-4ace-a3c8-27dcd51d21ed")
                    .unwrap()
                    .as_bytes()
        })
        .expect("nested Widevine pssh");
    assert_eq!(
        widevine.to_vec().unwrap(),
        (0..ORACLE_HEX.len() / 2)
            .map(|i| u8::from_str_radix(&ORACLE_HEX[2 * i..2 * i + 2], 16).unwrap())
            .collect::<Vec<_>>(),
        "published Complex.xml pssh payload"
    );
}

#[test]
fn real_labels_vector_ors_rules_naming_the_same_kid() {
    let Some(text) = vector("UsageRulesBasedOnLabels.xml") else {
        return;
    };
    let doc = parse_str(&text, &limits()).expect("parse published labels vector");
    let keys = fake_keys(&doc);
    // The two real rules for ba6c62d6 name `Audio` and `Commentary` among
    // their LabelFilters (§5.2.13.1: same-type filters OR, and multiple rules
    // naming the same key also OR): both must select this exact kid.
    for labels in [
        vec!["Audio"],
        vec!["Commentary"],
        vec!["Audio", "Commentary"],
    ] {
        let facts =
            TrackFacts::new(false).with_labels(labels.iter().map(|s| (*s).into()).collect());
        let result =
            plan_from_keys(&doc, &keys, &[facts], &xml_limits()).expect("one key, no ambiguity");
        assert_eq!(kid_text(result.tracks[0].kid), LABELS_KID);
    }
}

#[test]
fn ambiguity_test_from_mutated_real_labels_vector_names_track_and_kids() {
    let Some(mut text) = vector("UsageRulesBasedOnLabels.xml") else {
        return;
    };
    // Mutation of the real vector: add a second, DIFFERENT kid matching the
    // same `Audio` label. Reverting same-kid OR in `select_kid` makes
    // `real_labels_vector_ors_rules_naming_the_same_kid` fail, while this test
    // proves genuine conflicts remain a typed error.
    let extra = format!(
        "<ContentKeyUsageRule kid=\"{LABELS_OTHER_KID}\"><LabelFilter label=\"Audio\" /></ContentKeyUsageRule>"
    );
    let mutated = text.replace(
        "</ContentKeyUsageRuleList>",
        &format!("{extra}</ContentKeyUsageRuleList>"),
    );
    assert_ne!(text, mutated);
    text = mutated;
    let doc = parse_str(&text, &limits()).expect("parse mutated labels vector");
    let keys = fake_keys(&doc);
    let facts = TrackFacts::new(false).with_labels(vec!["Audio".into()]);
    match plan_from_keys(&doc, &keys, &[facts], &xml_limits()) {
        Err(Error::CpixAmbiguousKey {
            track,
            first,
            conflicting,
            ..
        }) => {
            assert_eq!(track, 0);
            assert_eq!(
                [first, conflicting],
                [kid_bytes(LABELS_KID), kid_bytes(LABELS_OTHER_KID)]
            );
        }
        other => panic!("typed ambiguity expected, got {other:?}"),
    }
}

/// Both spellings of an unrecognised filter (§5.2.13.1): one in the CPIX
/// namespace itself and one in a foreign namespace.
const UNKNOWN_FILTERS: [(&str, &str); 2] = [
    (r#"<CustomFilter value="x" />"#, "urn:dashif:org:cpix"),
    (
        r#"<ext:CustomFilter xmlns:ext="urn:example:unknown" value="x" />"#,
        "urn:example:unknown",
    ),
];

#[test]
fn unknown_filter_from_mutated_real_labels_vector_is_unusable() {
    for (filter, uri) in UNKNOWN_FILTERS {
        let Some(mut text) = vector("UsageRulesBasedOnLabels.xml") else {
            return;
        };
        // Mutation: add an unrecognised filter child to a rule for a DIFFERENT
        // kid. Per CPIX 2.3 §5.2.13.1 the rule is unusable: it must neither map
        // that key nor broaden matching for the real `Audio` rule.
        let extra = format!(
            "<ContentKeyUsageRule kid=\"{LABELS_OTHER_KID}\"><LabelFilter label=\"Audio\" />{filter}</ContentKeyUsageRule>"
        );
        text = text.replace(
            "</ContentKeyUsageRuleList>",
            &format!("{extra}</ContentKeyUsageRuleList>"),
        );
        let parsed = parse_str(&text, &limits()).expect("parse mutated labels vector");
        let rewritten = parse_str(
            &String::from_utf8(parsed.to_xml().unwrap()).unwrap(),
            &limits(),
        )
        .expect("parse written document");
        assert_eq!(parsed.usage_rules(), rewritten.usage_rules(), "{filter}");
        for doc in [parsed, rewritten] {
            assert!(
                doc.usage_rules()
                    .iter()
                    .any(|rule| !rule.unknown_filters.is_empty())
            );
            let unknown = doc
                .usage_rules()
                .iter()
                .flat_map(|rule| rule.unknown_filters.iter())
                .next()
                .expect("typed unknown filter");
            assert_eq!(unknown.namespace_uri(), Some(uri));
            assert_eq!(unknown.local_name(), "CustomFilter");
            assert_eq!(unknown.attributes().len(), 1);
            assert_eq!(unknown.attributes()[0].local_name(), "value");
            assert_eq!(unknown.attributes()[0].value(), "x");
            assert!(unknown.children().is_empty());
            assert_eq!(unknown.text(), "");
            let keys = fake_keys(&doc);
            let facts = TrackFacts::new(false).with_labels(vec!["Audio".into()]);
            let result = plan_from_keys(&doc, &keys, &[facts], &xml_limits())
                .expect("unknown filter must be ignored");
            assert_eq!(kid_text(result.tracks[0].kid), LABELS_KID);
        }

        // The unusable rule alone also cannot select its own key.
        let mut only_unknown = format!(
            r#"<CPIX xmlns="urn:dashif:org:cpix" xmlns:pskc="urn:ietf:params:xml:ns:keyprov:pskc">
          <ContentKeyList><ContentKey kid="37e3de05-9a3b-4c69-8970-63c17a95e0b7"><Data><pskc:Secret><pskc:PlainValue>3rWoHYasQubO6HbJGrGtLw==</pskc:PlainValue></pskc:Secret></Data></ContentKey></ContentKeyList>
          <ContentKeyUsageRuleList><ContentKeyUsageRule kid="37e3de05-9a3b-4c69-8970-63c17a95e0b7">{filter}</ContentKeyUsageRule></ContentKeyUsageRuleList>
        </CPIX>"#,
        );
        only_unknown.push(' ');
        let doc = parse_str(&only_unknown, &limits()).unwrap();
        let rewritten = parse_str(
            &String::from_utf8(doc.to_xml().unwrap()).unwrap(),
            &limits(),
        )
        .unwrap();
        for doc in [doc, rewritten] {
            assert!(matches!(
                plan_from_keys(
                    &doc,
                    &fake_keys(&doc),
                    &[TrackFacts::new(false)],
                    &xml_limits()
                ),
                Err(Error::CpixNoKeyForTrack { track: 0, .. })
            ));
        }
    }
}

#[test]
fn missing_key_and_unevaluable_constraint_are_typed_errors() {
    let doc = r#"<CPIX xmlns="urn:dashif:org:cpix" xmlns:pskc="urn:ietf:params:xml:ns:keyprov:pskc">
      <ContentKeyList>
        <ContentKey kid="bd5adf51-cf04-410f-aac3-ec63a69e929e"><Data><pskc:Secret><pskc:PlainValue>3rWoHYasQubO6HbJGrGtLw==</pskc:PlainValue></pskc:Secret></Data></ContentKey>
        <ContentKey kid="d2920429-87ab-41e6-a4c5-a8c836b6312e"><Data><pskc:Secret><pskc:PlainValue>3rWoHYasQubO6HbJGrGtLw==</pskc:PlainValue></pskc:Secret></Data></ContentKey>
      </ContentKeyList>
      <ContentKeyUsageRuleList>
        <ContentKeyUsageRule kid="bd5adf51-cf04-410f-aac3-ec63a69e929e" intendedTrackType="UHD">
          <VideoFilter minPixels="100000"/>
        </ContentKeyUsageRule>
        <ContentKeyUsageRule kid="d2920429-87ab-41e6-a4c5-a8c836b6312e" intendedTrackType="AUDIO">
          <BitrateFilter minBitrate="1000" maxBitrate="5000000"/>
        </ContentKeyUsageRule>
      </ContentKeyUsageRuleList>
    </CPIX>"#;
    let document = parse_str(doc, &limits()).unwrap();
    let keys = fake_keys(&document);
    let facts = TrackFacts::new(false).with_bitrate(40_000_000);
    assert!(matches!(
        plan_from_keys(&document, &keys, &[facts], &xml_limits()),
        Err(Error::CpixNoKeyForTrack { track: 0, .. })
    ));
    let facts = TrackFacts::new(false);
    assert!(matches!(
        plan_from_keys(&document, &keys, &[facts], &xml_limits()),
        Err(Error::CpixNoKeyForTrack { track: 0, .. })
    ));
}

#[test]
fn encrypted_document_without_real_keys_is_a_typed_error() {
    let Some(text) = vector("EncryptedContentKeys.xml") else {
        return;
    };
    let document = parse_str(&text, &limits()).expect("parse encrypted CPIX");
    assert!(!document.delivery_data().is_empty());
    assert!(document.content_keys().iter().any(|key| matches!(
        key.data.secret,
        Some(broadcast_cpix::model::SecretValue::Encrypted { .. })
    )));
    let facts = [TrackFacts::new(false).with_channels(2)];
    // No dummy document key: the only entry point takes real DeliveryKeys,
    // and the typed cause is the actual broadcast_cpix crypto error.
    let err = plan(
        &document,
        0,
        Some(&DeliveryKeys::new([0; 32], vec![0; 64])),
        TrustedTransport::attested(),
        &facts,
        &xml_limits(),
    )
    .expect_err("wrong keys must not produce content keys");
    match err {
        Error::CpixDecryptionFailed { ref source, .. } => {
            assert!(matches!(
                source.as_cpix_error(),
                broadcast_cpix::Error::MacMismatch { .. }
            ));
            assert!(std::error::Error::source(&err).is_some());
        }
        other => panic!("typed decryption cause expected, got {other:?}"),
    }
}

#[test]
fn non_applicable_key_period_rule_does_not_block_a_valid_key() {
    let doc = r#"<CPIX xmlns="urn:dashif:org:cpix" xmlns:pskc="urn:ietf:params:xml:ns:keyprov:pskc">
      <ContentKeyList>
        <ContentKey kid="bd5adf51-cf04-410f-aac3-ec63a69e929e"><Data><pskc:Secret><pskc:PlainValue>3rWoHYasQubO6HbJGrGtLw==</pskc:PlainValue></pskc:Secret></Data></ContentKey>
      </ContentKeyList>
      <ContentKeyPeriodList><ContentKeyPeriod id="p1" index="1"/></ContentKeyPeriodList>
      <ContentKeyUsageRuleList>
        <ContentKeyUsageRule kid="bd5adf51-cf04-410f-aac3-ec63a69e929e"><AudioFilter minChannels="1" maxChannels="2"/></ContentKeyUsageRule>
        <ContentKeyUsageRule kid="bd5adf51-cf04-410f-aac3-ec63a69e929e">
          <VideoFilter minPixels="100"/>
          <KeyPeriodFilter periodId="p1"/>
        </ContentKeyUsageRule>
      </ContentKeyUsageRuleList>
    </CPIX>"#;
    let document = parse_str(doc, &limits()).unwrap();
    let keys = fake_keys(&document);
    let facts = TrackFacts::new(false).with_channels(2).with_pixels(1000);
    let result = plan_from_keys(&document, &keys, &[facts], &xml_limits()).expect("audio key");
    assert_eq!(kid_text(result.tracks[0].kid), ORACLE_KID);
}

#[test]
fn published_key_rotation_vectors_are_refused_and_keep_every_published_key() {
    // PlainValue key bytes are published in the vector texts; provenance and
    // hashes are in `private/fixtures/cpix/PROVENANCE.md` lines 17-18, 40-41.
    const SINGLE: [(&str, &str); 2] = [
        (
            "7ce7f10d-a91b-41b9-b331-7999fd1abf4c",
            "s/zSNTG4TR2jY04srqSqFQ==",
        ),
        (
            "988395ce-667a-443a-b9cc-58ad7875a687",
            "B9mye8sHQJSOhOkbpKKpNg==",
        ),
    ];
    const MULTI: [(&str, &str); 4] = [
        (
            "7ce7f10d-a91b-41b9-b331-7999fd1abf4c",
            "s/zSNTG4TR2jY04srqSqFQ==",
        ),
        (
            "988395ce-667a-443a-b9cc-58ad7875a687",
            "B9mye8sHQJSOhOkbpKKpNg==",
        ),
        (
            "6bf7f10d-a91b-41b9-b331-7999fd1abe3b",
            "Dsgzmhp1SbGzGusuf35Z8g==",
        ),
        (
            "ab8395ce-667a-443a-b9cc-58ad7875b541",
            "87uye8sHQJSOhOkbpKKpgg==",
        ),
    ];
    for (name, published) in [
        ("KeyRotationMultiKeySinglePeriod.xml", &SINGLE[..]),
        ("KeyRotationMultiKeyMulitPeriod.xml", &MULTI[..]),
    ] {
        let Some(text) = vector(name) else { return };
        let doc = parse_str(&text, &limits()).unwrap_or_else(|e| panic!("{name}: {e:?}"));
        assert_eq!(doc.content_keys().len(), published.len());
        let keys = published_clear_keys(&doc);
        for (kid, value_b64) in published {
            let mut expected: [u8; 16] = broadcast_common::base64::base64_decode_strict(value_b64)
                .unwrap()
                .try_into()
                .unwrap();
            let mut actual = keys
                .iter()
                .find(|k| k.kid() == broadcast_cpix::KeyId::try_from(*kid).unwrap())
                .unwrap()
                .key()
                .as_bytes()
                .to_vec();
            assert_eq!(&mut actual[..], &mut expected[..], "{name} {kid}");
        }
        let map = key_map(&keys).unwrap();
        assert!(
            published
                .iter()
                .all(|(kid, _)| map.get(&kid_bytes(kid)).is_some())
        );
        let video = TrackFacts::new(true).with_pixels(2_073_600).with_fps(25);
        assert!(matches!(
            plan_from_keys(&doc, &keys, &[video], &xml_limits()),
            Err(Error::CpixKeyRotationNotCarried)
        ));
        let audio = TrackFacts::new(false).with_channels(2);
        assert!(matches!(
            plan_from_keys(&doc, &keys, &[audio], &xml_limits()),
            Err(Error::CpixKeyRotationNotCarried)
        ));
    }
}

#[test]
fn pssh_without_the_cenc_namespace_is_not_accepted() {
    let doc = format!(
        r#"<CPIX xmlns="urn:dashif:org:cpix" xmlns:pskc="urn:ietf:params:xml:ns:keyprov:pskc">
          <ContentKeyList><ContentKey kid="{ORACLE_KID}"><Data><pskc:Secret><pskc:PlainValue>{ORACLE_KEY_B64}</pskc:PlainValue></pskc:Secret></Data></ContentKey></ContentKeyList>
          <DRMSystemList><DRMSystem systemId="edef8ba9-79d6-4ace-a3c8-27dcd51d21ed" kid="{ORACLE_KID}"><ContentProtectionData>{wrong_ns}</ContentProtectionData></DRMSystem></DRMSystemList>
          <ContentKeyUsageRuleList><ContentKeyUsageRule kid="{ORACLE_KID}"><AudioFilter minChannels="1" maxChannels="2"/></ContentKeyUsageRule></ContentKeyUsageRuleList>
        </CPIX>"#,
        wrong_ns = broadcast_common::base64::base64_encode(
            br#"<pssh xmlns="urn:not:cenc">AAAAEHBzc2gAAAAAAAAAA</pssh>"#
        ),
    );
    let document = parse_str(&doc, &limits()).unwrap();
    let result = plan_from_keys(
        &document,
        &fake_keys(&document),
        &[TrackFacts::new(false).with_channels(2)],
        &xml_limits(),
    )
    .unwrap();
    assert!(
        result.tracks[0].pssh.is_empty(),
        "only urn:mpeg:cenc:2013 pssh is accepted"
    );
}

fn run_tool(command: &mut Command, what: &str) {
    let out = output_bounded(command, TOOL_DEADLINE).unwrap_or_else(|e| panic!("{what}: {e}"));
    assert!(
        out.status.success(),
        "{what}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn samples(path: &std::path::Path) -> Vec<Vec<u8>> {
    let bytes = std::fs::read(path).expect("read mp4");
    let media = media_from_mp4(bytes.as_slice(), CollectMode::Seekable).expect("demux mp4");
    media.tracks[0]
        .samples
        .iter()
        .map(|sample| sample.data.to_vec())
        .collect()
}

fn encrypt(
    clear: &test_harness::collect::Collected,
    key: [u8; 16],
    kid: [u8; 16],
    scheme: CencScheme,
) -> Vec<u8> {
    let cfg = EncryptConfig::new(
        scheme,
        kid,
        SubsamplePolicy::Video,
        IvGen::Counter { base: 0 },
    );
    let mut stage = CencEncryptStage::new(key, cfg).expect("encrypt config");
    let mut media = crate::cenc_support::run(&mut stage, clear).expect("encrypt");
    let track_id = media.tracks[0].spec.track_id;
    let protection = media.tracks[0].spec.protection.clone().expect("protection");
    let raw = crate::cmaf::package(&media).expect("package");
    let bytes = protect_init_segment(&raw, track_id, &protection, &test_harness::isobmff_limits())
        .expect("protect init");
    media.tracks.clear();
    bytes
}

fn openssl(cmd: &mut Command, what: &str) -> Vec<u8> {
    let out = output_bounded(cmd, TOOL_DEADLINE).unwrap_or_else(|e| panic!("{what}: {e:?}"));
    assert!(
        out.status.success(),
        "{what}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

fn rsa_unwrap(pem: &std::path::Path, blob: &[u8], what: &str) -> Vec<u8> {
    let input = test_fixtures::process::scratch_file("cpix-rsa-in", "bin");
    let output = test_fixtures::process::scratch_file("cpix-rsa-out", "bin");
    std::fs::write(&input, blob).unwrap();
    let mut cmd = Command::new(tool("openssl"));
    cmd.args(["pkeyutl", "-decrypt", "-inkey"])
        .arg(pem)
        .args(["-in"])
        .arg(&input)
        .args(["-out"])
        .arg(&output)
        .args([
            "-pkeyopt",
            "rsa_padding_mode:oaep",
            "-pkeyopt",
            "rsa_oaep_md:sha1",
            "-pkeyopt",
            "rsa_mgf1_md:sha1",
        ]);
    openssl(&mut cmd, what);
    std::fs::read(&output).expect("RSA plaintext")
}

/// `REQUIRE_MP4BOX=1` (or `REQUIRE_EXTERNAL_TOOLS`) makes either Bento4 or
/// GPAC missing a hard failure; without flags both skip loudly. Both gates
/// run before the test so a strict run cannot pass without its oracles.
fn mp4box_and_bento4_present() -> bool {
    let gp = tool_available("MP4Box", "-version");
    let b4 = tool_available_lenient("mp4decrypt", "--version");
    require_tool_probed(gp, "MP4Box", "REQUIRE_MP4BOX");
    require_tool_probed(b4, "mp4decrypt", "REQUIRE_MP4BOX");
    gp && b4
}

/// Unwrap Cert1's real document and MAC keys with openssl *outside* our crate.
fn cert1_delivery_keys(doc: &broadcast_cpix::CpixDocument) -> Option<DeliveryKeys> {
    let cert = test_fixtures::require("cpix/test-vectors/Cert1.pfx", "transmux cpix")?;
    let mut cmd = Command::new(tool("openssl"));
    cmd.args(["pkcs12", "-in"])
        .arg(&cert)
        .args(["-passin", "pass:Cert1", "-nodes", "-nocerts"]);
    let pem_text = openssl(&mut cmd, "openssl pkcs12 Cert1");
    let pem = test_fixtures::process::scratch_file("cpix-cert1", "pem");
    std::fs::write(&pem, &pem_text).unwrap();
    let recipient = &doc.delivery_data()[0];
    let document_key: [u8; 32] = rsa_unwrap(
        &pem,
        &recipient.document_key.cipher_value,
        "openssl unwrap document key",
    )
    .try_into()
    .expect("32-byte document key");
    let mac_cipher = match recipient.mac_method.as_ref().unwrap() {
        broadcast_cpix::model::MacMethod::EncryptedKey { encrypted_key, .. } => {
            &encrypted_key.cipher_value
        }
        other => panic!("Cert1 must have an RSA-encrypted MAC key, got {other:?}"),
    };
    let mac_key = rsa_unwrap(&pem, mac_cipher, "openssl unwrap MAC key");
    Some(DeliveryKeys::new(document_key, mac_key))
}

/// Non-circular external oracle: `EncryptedContentKeys.xml` (published by
/// DASH-IF) is decrypted by our crate with openssl-unwrapped Cert1 keys,
/// its kid is selected by a usage rule added by editing the vector text
/// (the published vector has no rules), and the clear AVC fixture is
/// encrypted with that selection. Both Bento4 and GPAC then decrypt using
/// the published Readme.md key VALUE as a constant, never our result.
/// `REQUIRE_MP4BOX=1`/`REQUIRE_OPENSSL=1` make missing oracles hard failures.
#[test]
fn cpix_selected_key_and_pssh_decrypt_with_bento4_and_gpac() {
    let openssl_present = if std::env::var_os("REQUIRE_OPENSSL").is_some()
        || std::env::var_os(REQUIRE_EXTERNAL_TOOLS).is_some()
    {
        require_tool("openssl", "version", "REQUIRE_OPENSSL")
    } else {
        tool_available("openssl", "version")
    };
    let players_present = mp4box_and_bento4_present();
    if !openssl_present {
        // `require_tool` above already printed the loud skip, or panicked.
        return;
    }
    let Some(text) = vector("EncryptedContentKeys.xml") else {
        return;
    };
    let rule = format!(
        "<ContentKeyUsageRuleList><ContentKeyUsageRule kid=\"{ORACLE_KID}\"><AudioFilter minChannels=\"1\" maxChannels=\"2\"/></ContentKeyUsageRule></ContentKeyUsageRuleList>"
    );
    assert!(text.contains("</ContentKeyList></CPIX>"));
    // Only the vector text is edited, to add the rule absent from this vector.
    let text = text.replace(
        "</ContentKeyList></CPIX>",
        &format!("</ContentKeyList>{rule}</CPIX>"),
    );
    let doc = parse_str(&text, &limits()).expect("parse EncryptedContentKeys.xml with added rule");
    let Some(delivery_keys) = cert1_delivery_keys(&doc) else {
        return;
    };
    let facts = [TrackFacts::new(false).with_channels(2)];
    let plan = plan(
        &doc,
        0,
        Some(&delivery_keys),
        TrustedTransport::attested(),
        &facts,
        &xml_limits(),
    )
    .expect("decrypt real Cert1 keys");
    let selected = &plan.tracks[0];
    assert_eq!(kid_text(selected.kid), ORACLE_KID);
    assert_eq!(
        selected.scheme, None,
        "no commonEncryptionScheme in the vector"
    );
    let published: [u8; 16] = broadcast_common::base64::base64_decode_strict(ORACLE_KEY_B64)
        .unwrap()
        .try_into()
        .unwrap();
    assert_eq!(
        selected.key, published,
        "our decryption matches the Readme value"
    );
    // Caller chooses the scheme: the CPIX document did not.
    let scheme = CencScheme::Cenc;

    let path = test_fixtures::path("mp4/cenc-interop/src-avc.mp4");
    let clear_bytes = std::fs::read(&path).expect("read clear AVC clip");
    let clear = media_from_mp4(clear_bytes.as_slice(), CollectMode::Seekable).expect("clear media");
    let expected = samples(&path);
    let protected = encrypt(&clear, selected.key, selected.kid, scheme);
    let dir = test_fixtures::process::scratch_dir("transmux_cpix");
    let input = dir.join("cpix-avc.mp4");
    std::fs::write(&input, &protected).unwrap();

    if !players_present {
        return;
    }

    // Independent tool keys: constants copied from the published Readme, not
    // `selected.key`. If our decryption were wrong, the tool output differs.
    let out = dir.join("out.mp4");
    let _ = std::fs::remove_file(&out);
    run_tool(
        Command::new(tool("mp4decrypt"))
            .arg("--key")
            .arg(format!(
                "{}:{}",
                ORACLE_KID.replace('-', ""),
                hex(&published)
            ))
            .arg(&input)
            .arg(&out),
        "mp4decrypt cpix-avc",
    );
    assert_eq!(samples(&out), expected, "Bento4 cpix-avc");

    let drm = dir.join("drm.xml");
    std::fs::write(
        &drm,
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" ?>\n<GPACDRM type=\"CENC AES-CTR\">\n<CrypTrack trackID=\"1\" IsEncrypted=\"1\" IV_size=\"8\" first_IV=\"0x0000000000000000\" saiSavedBox=\"senc\">\n<key KID=\"0x{}\" value=\"0x{}\"/>\n</CrypTrack>\n</GPACDRM>\n",
            ORACLE_KID.replace('-', ""),
            hex(&published)
        ),
    )
    .unwrap();
    let _ = std::fs::remove_file(&out);
    run_tool(
        Command::new(tool("MP4Box"))
            .arg("-decrypt")
            .arg(&drm)
            .arg(&input)
            .arg("-out")
            .arg(&out),
        "MP4Box -decrypt cpix-avc",
    );
    assert_eq!(samples(&out), expected, "GPAC cpix-avc");
}

fn hex(bytes: &[u8; 16]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[test]
fn cbcs_scheme_and_explicit_iv_are_carried_from_cpix() {
    // Published fourCC `cbcs` and a 16-byte base64 explicit IV.
    const IV_B64: &str = "AAECAwQFBgcICQoLDA0ODw==";
    let doc = format!(
        r#"<CPIX xmlns="urn:dashif:org:cpix" xmlns:pskc="urn:ietf:params:xml:ns:keyprov:pskc">
          <ContentKeyList><ContentKey kid="{ORACLE_KID}" commonEncryptionScheme="cbcs" explicitIV="{IV_B64}"><Data><pskc:Secret><pskc:PlainValue>{ORACLE_KEY_B64}</pskc:PlainValue></pskc:Secret></Data></ContentKey></ContentKeyList>
          <ContentKeyUsageRuleList><ContentKeyUsageRule kid="{ORACLE_KID}"><AudioFilter minChannels="1" maxChannels="2"/></ContentKeyUsageRule></ContentKeyUsageRuleList>
        </CPIX>"#
    );
    let document = parse_str(&doc, &limits()).unwrap();
    let keys = plan(
        &document,
        0,
        None,
        TrustedTransport::attested(),
        &[TrackFacts::new(false).with_channels(2)],
        &xml_limits(),
    )
    .unwrap();
    let selected = &keys.tracks[0];
    assert_eq!(selected.scheme, Some(CencScheme::Cbcs));
    let iv: [u8; 16] = broadcast_common::base64::base64_decode_strict(IV_B64)
        .unwrap()
        .try_into()
        .unwrap();
    assert_eq!(selected.iv, Some(iv));
    let cfg = EncryptConfig::new(
        selected.scheme.unwrap_or(CencScheme::Cenc),
        selected.kid,
        SubsamplePolicy::WholeSample,
        IvGen::Constant(iv),
    );
    CencEncryptStage::new(selected.key, cfg).expect("cbcs stage with constant IV");
}

#[test]
fn cenc_stage_accepts_the_selected_key() {
    let doc = parse_str(
        &format!(
            r#"<CPIX xmlns="urn:dashif:org:cpix" xmlns:pskc="urn:ietf:params:xml:ns:keyprov:pskc">
              <ContentKeyList><ContentKey kid="{ORACLE_KID}"><Data><pskc:Secret><pskc:PlainValue>{ORACLE_KEY_B64}</pskc:PlainValue></pskc:Secret></Data></ContentKey></ContentKeyList>
              <ContentKeyUsageRuleList><ContentKeyUsageRule kid="{ORACLE_KID}"><AudioFilter minChannels="1" maxChannels="2"/></ContentKeyUsageRule></ContentKeyUsageRuleList>
            </CPIX>"#
        ),
        &limits(),
    )
    .unwrap();
    let keys = plan(
        &doc,
        0,
        None,
        TrustedTransport::attested(),
        &[TrackFacts::new(false).with_channels(2)],
        &xml_limits(),
    )
    .unwrap();
    let selected = &keys.tracks[0];
    let cfg = EncryptConfig::new(
        selected.scheme.unwrap_or(CencScheme::Cenc),
        selected.kid,
        SubsamplePolicy::WholeSample,
        IvGen::Counter { base: 0 },
    );
    let _stage = CencEncryptStage::new(selected.key, cfg).expect("CencEncryptStage::new");
}

#[test]
fn plan_requires_a_mandatory_transport_attestation() {
    type PlanFn = fn(
        &broadcast_cpix::CpixDocument,
        usize,
        Option<&DeliveryKeys>,
        TrustedTransport,
        &[TrackFacts],
        &broadcast_common::xml_chars::XmlLimits,
    ) -> Result<transmux::cpix::CpixCencPlan, Error>;
    let signature: PlanFn = plan;
    let doc = parse_str(
        r#"<CPIX xmlns="urn:dashif:org:cpix" xmlns:pskc="urn:ietf:params:xml:ns:keyprov:pskc" xmlns:ds="http://www.w3.org/2000/09/xmldsig#"><ds:Signature/><ContentKeyList><ContentKey kid="bd5adf51-cf04-410f-aac3-ec63a69e929e"><Data><pskc:Secret><pskc:PlainValue>3rWoHYasQubO6HbJGrGtLw==</pskc:PlainValue></pskc:Secret></Data></ContentKey></ContentKeyList><ContentKeyUsageRuleList><ContentKeyUsageRule kid="bd5adf51-cf04-410f-aac3-ec63a69e929e"><AudioFilter minChannels="1" maxChannels="2"/></ContentKeyUsageRule></ContentKeyUsageRuleList></CPIX>"#,
        &Limits::for_profile(Profile::Embedded),
    )
    .expect("parse document with a recorded signature");
    assert_eq!(doc.signatures().len(), 1);
    let facts = [TrackFacts::new(false).with_channels(2)];
    let result = signature(
        &doc,
        0,
        None,
        TrustedTransport::attested(),
        &facts,
        &broadcast_common::xml_chars::XmlLimits::for_profile(Profile::Embedded),
    )
    .expect("attested transport admits the document");
    assert_eq!(result.tracks.len(), 1);
}
