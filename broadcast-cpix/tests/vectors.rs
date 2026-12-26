//! Real-fixture gates for the CPIX 2.3 crate.
//!
//! Oracle: the upstream DASH-IF `cpix-test-vectors` published `Readme.md`
//! (decrypted content-key values) and `PROVENANCE.md` (counts, DRM system ids,
//! file encodings), not this crate's own writer. Private fixtures are reached
//! only through `test-fixtures::private`.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::Duration;

use test_fixtures::process::{self, output_bounded, scratch_file, tool};

use broadcast_core::error::LimitExceeded;
use broadcast_cpix::crypto::decrypt_content_key;
use broadcast_cpix::model::{CpixDocument, DecryptedKey, KeyId, MacMethod, SecretValue};
use broadcast_cpix::parse::NS_DS;
use broadcast_cpix::{DeliveryKeys, TrustedTransport};
use broadcast_cpix::{Error, Limits, Profile, parse};

const VECTOR_NAMES: [&str; 13] = [
    "ClearContentKeysOnly.xml",
    "Complex.xml",
    "EmptyDocument.xml",
    "EncryptedContentKeys.xml",
    "EncryptedContentKeysWithMultipleRecipients.xml",
    "EvenMoreComplex.xml",
    "Invalid_BadContentKeysSignature.xml",
    "Invalid_BadDocumentSignature.xml",
    "Invalid_WrongMac.xml",
    "KeyRotationMultiKeyMulitPeriod.xml",
    "KeyRotationMultiKeySinglePeriod.xml",
    "RecipientsWithoutContentKeys.xml",
    "UsageRulesBasedOnLabels.xml",
];

/// The published DASH-IF vectors are private fixtures: `None` (after a loud
/// `SKIPPED` line) when the private tier is unavailable.
fn fixtures() -> Option<Vec<(&'static str, Vec<u8>)>> {
    let mut out = Vec::new();
    for name in VECTOR_NAMES {
        let (_, bytes) = vector(name)?;
        out.push((name, bytes));
    }
    Some(out)
}

fn vector(name: &'static str) -> Option<(&'static str, Vec<u8>)> {
    let path = test_fixtures::require(&format!("cpix/test-vectors/{name}"), "broadcast-cpix")
        .or_else(|| {
            eprintln!("broadcast-cpix: SKIPPED - private CPIX vector {name} unavailable");
            None
        })?;
    Some((name, std::fs::read(&path).expect("read CPIX vector")))
}

fn limits() -> Limits {
    Limits::for_profile(Profile::Server)
        .with_max_keys(256)
        .with_max_drm_systems(256)
        .with_max_rules(512)
        .with_max_periods(128)
        .with_max_recipients(64)
        .with_max_signatures(256)
        .with_max_update_history(256)
}

/// `Some(doc)` for a private CPIX vector, `None` on a loud skip when the
/// private tier is unavailable.
fn doc(name: &'static str) -> Option<CpixDocument> {
    let (_, bytes) = vector(name)?;
    Some(parse(&bytes, &limits()).expect("parse vector"))
}

fn kid(s: &str) -> KeyId {
    KeyId::try_from(s).expect("valid key id")
}

fn plain_b64(doc: &CpixDocument) -> Vec<(String, String)> {
    doc.content_keys()
        .iter()
        .filter_map(|k| match &k.data.secret {
            Some(SecretValue::Plain { value }) => Some((
                k.kid.to_string(),
                broadcast_common::base64::base64_encode(value.as_bytes()),
            )),
            _ => None,
        })
        .collect()
}

#[test]
fn every_vector_parses_and_round_trips_to_an_equal_model() {
    let Some(fixtures) = fixtures() else { return };
    for (name, bytes) in fixtures {
        let mut first =
            parse(&bytes, &limits()).unwrap_or_else(|e| panic!("{name} must parse: {e}"));
        let legacy_flags: Vec<_> = first
            .content_keys()
            .iter()
            .map(|k| k.explicit_iv_is_legacy_text)
            .collect();
        first.clear_signatures();
        let xml = first
            .to_xml()
            .unwrap_or_else(|e| panic!("{name} write: {e}"));
        let second = parse(&xml, &limits()).unwrap_or_else(|e| panic!("{name} re-parse: {e}"));
        assert_eq!(first, second, "{name} model changed on round-trip");
        assert_eq!(
            second
                .content_keys()
                .iter()
                .map(|k| k.explicit_iv_is_legacy_text)
                .collect::<Vec<_>>(),
            legacy_flags,
            "{name} explicitIV text form must survive the writer"
        );
        assert!(!legacy_flags.is_empty() || second.content_keys().is_empty());
    }
}

#[test]
fn oracle_counts_and_system_ids_match_provenance() {
    let Some(encrypted) = doc("EncryptedContentKeys.xml") else {
        return;
    };
    assert_eq!(encrypted.delivery_data().len(), 1);
    assert_eq!(encrypted.content_keys().len(), 4);
    let Some(multi) = doc("EncryptedContentKeysWithMultipleRecipients.xml") else {
        return;
    };
    assert_eq!(multi.delivery_data().len(), 4);
    assert_eq!(multi.content_keys().len(), 4);
    let Some(empty) = doc("EmptyDocument.xml") else {
        return;
    };
    assert_eq!(empty.content_keys().len(), 0);
    let Some(recipients) = doc("RecipientsWithoutContentKeys.xml") else {
        return;
    };
    assert_eq!(recipients.content_keys().len(), 0);
    let Some(complex) = doc("Complex.xml") else {
        return;
    };
    assert_eq!(complex.content_keys().len(), 4);
    assert_eq!(complex.drm_systems().len(), 12);
    for id in [
        "edef8ba9-79d6-4ace-a3c8-27dcd51d21ed",
        "9a04f079-9840-4286-ab92-e65be0885f95",
        "94ce86fb-07ff-4f43-adb8-93d2fa968ca2",
    ] {
        assert!(complex.drm_systems().iter().any(|d| d.system_id == kid(id)));
    }
    assert_eq!(complex.signatures().len(), 9);
    assert_eq!(complex.content_key_periods().len(), 0);
    assert_eq!(complex.update_history().len(), 0);
    let Some(even) = doc("EvenMoreComplex.xml") else {
        return;
    };
    assert_eq!(even.content_keys().len(), complex.content_keys().len());
    assert_eq!(even.drm_systems().len(), complex.drm_systems().len());
    assert_eq!(even.usage_rules().len(), complex.usage_rules().len());
    assert_eq!(even.delivery_data().len(), complex.delivery_data().len());
    assert_eq!(
        even.content_key_periods().len(),
        complex.content_key_periods().len()
    );
    assert_eq!(even.update_history().len(), complex.update_history().len());
}

#[test]
fn utf16_and_utf8_boms_are_transcoded() {
    // `EvenMoreComplex.xml` is UTF-16LE with a BOM; the typed facts come from
    // the published provenance, not from this crate's writer.
    let Some(path) = fixture_path("EvenMoreComplex.xml") else {
        return;
    };
    let bytes = std::fs::read(&path).expect("read UTF-16LE vector");
    assert_eq!(&bytes[..2], &[0xFF, 0xFE], "fixture must be UTF-16LE");
    let mut utf16 = parse(&bytes, &limits()).expect("parse UTF-16LE vector");
    assert_eq!(utf16.content_keys().len(), 4);
    assert_eq!(utf16.drm_systems().len(), 12);
    assert_eq!(utf16.delivery_data().len(), 2);
    utf16.clear_signatures();
    let round_trip = parse(&utf16.to_xml().unwrap(), &limits()).unwrap();
    assert_eq!(utf16, round_trip);

    let Some(complex_path) = fixture_path("Complex.xml") else {
        return;
    };
    let utf8 = std::fs::read(complex_path).unwrap();
    assert_eq!(&utf8[..3], &[0xEF, 0xBB, 0xBF]);
    let Some(complex) = doc("Complex.xml") else {
        return;
    };
    assert!(!complex.content_keys().is_empty());
}

#[test]
fn utf16be_bom_inline_document_is_transcoded() {
    let xml = "<CPIX xmlns=\"urn:dashif:org:cpix\"><ContentKeyList><ContentKey kid=\"bd5adf51-cf04-410f-aac3-ec63a69e929e\"/></ContentKeyList></CPIX>";
    let mut bytes = vec![0xFE, 0xFF];
    for unit in xml.encode_utf16() {
        bytes.extend_from_slice(&unit.to_be_bytes());
    }
    let d = parse(&bytes, &limits()).expect("parse UTF-16BE vector");
    assert_eq!(d.content_keys().len(), 1);
    assert_eq!(
        d.content_keys()[0].kid.to_string(),
        "bd5adf51-cf04-410f-aac3-ec63a69e929e"
    );
}

#[test]
fn multiple_mac_methods_and_mac_key_reference_are_typed() {
    let Some(multi) = doc("EncryptedContentKeysWithMultipleRecipients.xml") else {
        return;
    };
    assert_eq!(multi.delivery_data().len(), 4);
    assert!(
        multi
            .delivery_data()
            .iter()
            .all(|d| matches!(d.mac_method, Some(MacMethod::EncryptedKey { .. })))
    );

    let reference = r#"<CPIX xmlns="urn:dashif:org:cpix" xmlns:pskc="urn:ietf:params:xml:ns:keyprov:pskc" xmlns:enc="http://www.w3.org/2001/04/xmlenc#"><DeliveryDataList><DeliveryData><DocumentKey Algorithm="http://www.w3.org/2001/04/xmlenc#aes256-cbc"><Data><pskc:Secret><pskc:EncryptedValue><enc:EncryptionMethod Algorithm="http://www.w3.org/2001/04/xmlenc#rsa-oaep-mgf1p"/><enc:CipherData><enc:CipherValue>AA==</enc:CipherValue></enc:CipherData></pskc:EncryptedValue></pskc:Secret></Data></DocumentKey></DeliveryData></DeliveryDataList></CPIX>"#;
    let xml = reference.replace(
        "<DocumentKey Algorithm=",
        r#"<MACMethod Algorithm="http://www.w3.org/2001/04/xmldsig-more#hmac-sha512"><pskc:MACKeyReference>key-ref-1</pskc:MACKeyReference></MACMethod><DocumentKey Algorithm="#,
    );
    let d = parse(xml.as_bytes(), &limits()).unwrap();
    assert!(matches!(
        d.delivery_data()[0].mac_method,
        Some(MacMethod::KeyReference { .. })
    ));
    let out = String::from_utf8(d.to_xml().unwrap()).unwrap();
    assert!(out.contains("pskc:MACKeyReference>key-ref-1"));
}

#[test]
fn offset_datetime_lexical_form_is_preserved() {
    let xml = r#"<CPIX xmlns="urn:dashif:org:cpix"><ContentKeyPeriodList><ContentKeyPeriod id="p" start="2024-01-02T03:04:05+02:30" end="2024-01-02T04:00:00Z"/></ContentKeyPeriodList></CPIX>"#;
    let d = parse(xml.as_bytes(), &limits()).unwrap();
    assert_eq!(
        d.content_key_periods()[0].start.as_ref().unwrap().lexical,
        "2024-01-02T03:04:05+02:30"
    );
    let out = String::from_utf8(d.to_xml().unwrap()).unwrap();
    assert!(out.contains("start=\"2024-01-02T03:04:05+02:30\""));
}

#[test]
fn clear_keys_are_returned_through_the_decrypt_api() {
    let Some(d) = doc("ClearContentKeysOnly.xml") else {
        return;
    };
    let keys = decrypt_content_key(&d, 0, None, TrustedTransport::attested())
        .expect("plain keys need no delivery data");
    assert_eq!(keys.len(), d.content_keys().len());
    for (expected, got) in plain_b64(&d).into_iter().zip(keys.iter()) {
        assert_eq!(got.kid().to_string(), expected.0);
        assert_eq!(
            broadcast_common::base64::base64_encode(got.key().as_bytes()),
            expected.1
        );
    }
}

#[test]
fn invalid_wrong_mac_loads_but_decryption_reports_the_key_id() {
    if !openssl_present() {
        return;
    }
    // Use the published, untouched vector with the real Cert1 document and
    // MAC keys unwrapped by openssl; never overwrite the published MAC.
    let Some(d) = doc("Invalid_WrongMac.xml") else {
        return;
    };
    assert_eq!(d.content_keys().len(), 1);
    let Some(keys) = cert1_delivery_keys("Invalid_WrongMac.xml") else {
        return;
    };
    let err = decrypt_content_key(&d, 0, Some(&keys), TrustedTransport::attested())
        .expect_err("published MAC must fail");
    match err {
        Error::MacMismatch { kid: k, .. } => {
            assert_eq!(
                k.to_string(),
                "5ad2b739-4f46-48df-9a44-aab8c35abf71",
                "exact published kid"
            );
        }
        other => panic!("expected MacMismatch, got {other:?}"),
    }
}

#[test]
fn invalid_signature_vectors_load_and_signatures_are_recorded() {
    for name in [
        "Invalid_BadContentKeysSignature.xml",
        "Invalid_BadDocumentSignature.xml",
    ] {
        let Some(d) = doc(name) else { return };
        assert!(!d.signatures().is_empty(), "{name} must record signatures");
        assert!(!d.content_keys().is_empty(), "{name} must still parse");
        assert!(d.to_xml().unwrap().windows(9).all(|w| w != b"ds:Signature"));
    }
}

#[test]
fn signature_reference_uris_are_read_from_signed_info() {
    let expected: [(&str, &[&str]); 3] = [
        (
            "Complex.xml",
            &[
                "#DeliveryDataList",
                "#DeliveryDataList",
                "#ContentKeyList",
                "#ContentKeyList",
                "#DRMSystemList",
                "#DRMSystemList",
                "#ContentKeyUsageRuleList",
                "#ContentKeyUsageRuleList",
                "",
            ],
        ),
        ("Invalid_BadContentKeysSignature.xml", &["#ContentKeyList"]),
        ("Invalid_BadDocumentSignature.xml", &[""]),
    ];
    for (name, uris) in expected {
        let Some(d) = doc(name) else { return };
        let got: Vec<Vec<String>> = d
            .signatures()
            .iter()
            .map(|s| s.reference_uris.clone())
            .collect();
        let want: Vec<Vec<String>> = uris.iter().map(|u| vec![(*u).to_owned()]).collect();
        assert_eq!(got, want, "{name}");
    }
}

#[test]
fn writer_never_emits_signatures_and_mutation_changes_output() {
    let Some(mut d) = doc("Complex.xml") else {
        return;
    };
    let with_signatures = d.to_xml().unwrap();
    assert!(!String::from_utf8_lossy(&with_signatures).contains("<ds:Signature"));
    let before = d.content_keys().len();
    d.push_content_key(d.content_keys()[0].clone());
    assert_eq!(d.content_keys().len(), before + 1);
    assert_ne!(d.to_xml().unwrap(), with_signatures);
}

#[test]
fn key_rotation_and_filters_are_typed() {
    let Some(d) = doc("KeyRotationMultiKeySinglePeriod.xml") else {
        return;
    };
    assert_eq!(d.content_key_periods().len(), 1);
    assert_eq!(d.content_key_periods()[0].index, Some(1));
    assert!(d.content_keys().iter().all(|k| k.explicit_iv.is_some()));
    assert!(!d.usage_rules().is_empty());
    let Some(labels) = doc("UsageRulesBasedOnLabels.xml") else {
        return;
    };
    assert!(
        labels
            .usage_rules()
            .iter()
            .any(|r| !r.label_filters.is_empty())
    );
}

#[test]
fn limits_are_enforced_before_allocation() {
    let Some(path) = fixture_path("EncryptedContentKeys.xml") else {
        return;
    };
    let bytes = std::fs::read(path).unwrap();
    let tight = Limits::for_profile(Profile::Embedded).with_max_keys(1);
    match parse(&bytes, &tight) {
        Err(Error::Limit(LimitExceeded {
            what, limit, value, ..
        })) => {
            assert_eq!(what, "ContentKey");
            assert_eq!(limit, 1);
            assert!(value > limit);
        }
        other => panic!("expected core Limit error for keys, got {other:?}"),
    }
    let err = parse(b"not xml", &limits()).unwrap_err();
    assert!(matches!(err, Error::Xml(_)), "{err:?}");
}

#[test]
fn usage_rule_limit_is_a_core_limit_error() {
    let kid = "bd5adf51-cf04-410f-aac3-ec63a69e929e";
    let xml = format!(
        "<CPIX xmlns=\"urn:dashif:org:cpix\"><ContentKeyUsageRuleList>\
         <ContentKeyUsageRule kid=\"{kid}\"/><ContentKeyUsageRule kid=\"{kid}\"/>\
         </ContentKeyUsageRuleList></CPIX>"
    );
    let tight = limits().with_max_rules(1);
    match parse(xml.as_bytes(), &tight) {
        Err(Error::Limit(LimitExceeded {
            what, limit, value, ..
        })) => {
            assert_eq!(what, "ContentKeyUsageRule");
            assert_eq!((limit, value), (1, 2));
        }
        other => panic!("expected core Limit error for rules, got {other:?}"),
    }
}

#[test]
fn key_id_rejects_malformed_text() {
    assert!(KeyId::try_from("not-a-uuid").is_err());
    let k = kid("bd5adf51-cf04-410f-aac3-ec63a69e929e");
    assert_eq!(k.to_string(), "bd5adf51-cf04-410f-aac3-ec63a69e929e");
    assert_eq!(k.as_bytes().len(), 16);
}

/// Whether the oracle is present: absence skips loudly, and
/// `REQUIRE_OPENSSL=1` makes it fatal.
fn openssl_present() -> bool {
    process::require_tool("openssl", "version", "REQUIRE_OPENSSL")
}

fn openssl(cmd: &mut std::process::Command) -> Vec<u8> {
    let out = output_bounded(cmd, Duration::from_secs(30)).expect("run openssl");
    assert!(
        out.status.success(),
        "openssl failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

/// `Some(path)` for a private CPIX companion file, `None` after a loud skip
/// line when the private tier is unavailable.
fn fixture_path(name: &str) -> Option<PathBuf> {
    let rel = format!("cpix/test-vectors/{name}");
    match test_fixtures::require(&rel, "broadcast-cpix") {
        Some(path) => Some(path),
        None => {
            eprintln!("broadcast-cpix: SKIPPED - private CPIX fixture {name} unavailable");
            None
        }
    }
}

fn rsa_unwrap(pem_path: &std::path::Path, blob: &[u8], label: &str) -> Vec<u8> {
    let input = scratch_file("cpix-rsa-in", "bin");
    let output = scratch_file("cpix-rsa-out", "bin");
    std::fs::write(&input, blob).expect("write RSA ciphertext");
    let mut cmd = std::process::Command::new(tool("openssl"));
    cmd.args([
        "pkeyutl",
        "-decrypt",
        "-inkey",
        pem_path.to_str().unwrap(),
        "-in",
        input.to_str().unwrap(),
        "-out",
        output.to_str().unwrap(),
        "-pkeyopt",
        "rsa_padding_mode:oaep",
        "-pkeyopt",
        "rsa_oaep_md:sha1",
        "-pkeyopt",
        "rsa_mgf1_md:sha1",
    ]);
    let out = output_bounded(&mut cmd, Duration::from_secs(30))
        .unwrap_or_else(|e| panic!("openssl RSA unwrap for {label}: {e:?}"));
    assert!(
        out.status.success(),
        "openssl RSA unwrap for {label} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    std::fs::read(&output).expect("read RSA plaintext")
}

const PUBLISHED_KEYS: [(&str, &str); 4] = [
    (
        "bd5adf51-cf04-410f-aac3-ec63a69e929e",
        "3rWoHYasQubO6HbJGrGtLw==",
    ),
    (
        "d2920429-87ab-41e6-a4c5-a8c836b6312e",
        "O5w9FdZiwmQK4uIXzAziaQ==",
    ),
    (
        "e17ba4b8-faff-4d30-bcba-7485e3f2e884",
        "Cwu/3hSBBRQ7SurBdZD5ow==",
    ),
    (
        "0ae6b9ad-92d2-4ebe-882b-1d07dee70715",
        "FB6/Eck9Y9SXy6bY8UU/Mw==",
    ),
];

fn prove_published_keys(vector: &'static str, recipient: usize, cert: &str) {
    if !openssl_present() {
        return;
    }
    let Some(d) = doc(vector) else { return };
    let recipient_index = recipient;
    let recipient = &d.delivery_data()[recipient_index];
    let Some(cert_path) = fixture_path(&format!("{cert}.pfx")) else {
        return;
    };
    let mut key_cmd = std::process::Command::new(tool("openssl"));
    key_cmd.args(["pkcs12", "-in"]).arg(&cert_path).args([
        "-passin",
        format!("pass:{cert}").as_str(),
        "-nodes",
        "-nocerts",
    ]);
    let pem = openssl(&mut key_cmd);
    let pem_path = scratch_file("cpix-cert", "pem");
    std::fs::write(&pem_path, &pem).unwrap();
    let document_key: [u8; 32] = rsa_unwrap(
        &pem_path,
        &recipient.document_key.cipher_value,
        "document key",
    )
    .try_into()
    .expect("32-byte document key");
    let mac_method = recipient.mac_method.as_ref().unwrap();
    let mac_cipher_value = match mac_method {
        MacMethod::EncryptedKey { encrypted_key, .. } => &encrypted_key.cipher_value,
        MacMethod::KeyReference { .. } => panic!("fixture must carry an encrypted MAC key"),
        _ => panic!("unknown MACMethod variant"),
    };
    let mac_key = rsa_unwrap(&pem_path, mac_cipher_value, "MAC key");
    let delivery_keys = DeliveryKeys::new(document_key, mac_key);
    let keys = decrypt_content_key(
        &d,
        recipient_index,
        Some(&delivery_keys),
        TrustedTransport::attested(),
    )
    .expect("decrypt with oracle key");
    assert_eq!(keys.len(), d.content_keys().len());
    for (expected, got) in PUBLISHED_KEYS.iter().zip(keys.iter()) {
        if vector == "EncryptedContentKeys.xml" {
            assert_eq!(got.kid(), kid(expected.0));
        }
        let bytes = if vector == "EncryptedContentKeys.xml" {
            broadcast_common::base64::base64_decode_strict(expected.1).unwrap()
        } else {
            openssl_aes_decrypt(&document_key, &got_cipher_value(&d, got))
        };
        assert_eq!(got.key().as_bytes(), bytes.as_slice());
    }
}

fn got_cipher_value(d: &CpixDocument, got: &DecryptedKey) -> Vec<u8> {
    let content = d
        .content_keys()
        .iter()
        .find(|key| key.kid == got.kid())
        .unwrap();
    match content.data.secret.as_ref().unwrap() {
        SecretValue::Encrypted { encrypted, .. } => encrypted.cipher_value.clone(),
        SecretValue::Plain { value } => value.as_bytes().to_vec(),
        _ => panic!("unknown SecretValue variant"),
    }
}

fn openssl_aes_decrypt(key: &[u8; 32], blob: &[u8]) -> Vec<u8> {
    let input = scratch_file("cpix-aes-in", "bin");
    let output = scratch_file("cpix-aes-out", "bin");
    std::fs::write(&input, &blob[16..]).expect("write AES ciphertext");
    let mut cmd = std::process::Command::new(tool("openssl"));
    cmd.args([
        "enc",
        "-d",
        "-aes-256-cbc",
        "-K",
        &broadcast_common::hex::hex_encode(key),
        "-iv",
        &broadcast_common::hex::hex_encode(&blob[..16]),
        "-in",
        input.to_str().unwrap(),
        "-out",
        output.to_str().unwrap(),
    ]);
    let out = output_bounded(&mut cmd, Duration::from_secs(30)).expect("run openssl AES decrypt");
    assert!(out.status.success(), "openssl AES decrypt failed");
    std::fs::read(&output).expect("read AES plaintext")
}

#[test]
fn openssl_document_key_proves_published_decrypted_values() {
    prove_published_keys("EncryptedContentKeys.xml", 0, "Cert1");
}

#[test]
fn openssl_second_recipient_proves_published_decrypted_values() {
    prove_published_keys("EncryptedContentKeysWithMultipleRecipients.xml", 1, "Cert2");
}

#[test]
fn unknown_usage_rule_filters_are_recorded_and_round_trip() {
    // Edit a real published vector: §5.2.13.1's xs:any child must make the
    // rule unusable, but its URI, local name, attributes and content survive.
    let Some(path) = fixture_path("UsageRulesBasedOnLabels.xml") else {
        return;
    };
    let xml = String::from_utf8(std::fs::read(path).unwrap()).unwrap();
    let needle = "<ContentKeyUsageRule";
    let start = xml.find(needle).expect("fixture has a usage rule");
    let end = xml[start..]
        .find("</ContentKeyUsageRule>")
        .expect("rule end")
        + start;
    let mut edited = String::new();
    edited.push_str(&xml[..end]);
    edited.push_str(
        r#"<x:CustomFilter xmlns:x="urn:example:cpix:filter" mode="x"><x:Param value="y"/></x:CustomFilter>"#,
    );
    edited.push_str(&xml[end..]);
    let first = parse(edited.as_bytes(), &limits()).expect("parse edited vector");
    let filter = &first.usage_rules()[0].unknown_filters[0];
    assert_eq!(filter.local_name(), "CustomFilter");
    assert_eq!(filter.namespace_uri(), Some("urn:example:cpix:filter"));
    assert_eq!(filter.to_string(), "{urn:example:cpix:filter}CustomFilter");
    assert_eq!(filter.attributes().len(), 1);
    assert_eq!(filter.attributes()[0].local_name(), "mode");
    assert_eq!(filter.attributes()[0].value(), "x");
    assert_eq!(filter.attributes()[0].namespace_uri(), None);
    assert_eq!(filter.children().len(), 1);
    assert_eq!(filter.children()[0].local_name(), "Param");
    assert_eq!(
        filter.children()[0].namespace_uri(),
        Some("urn:example:cpix:filter")
    );
    assert_eq!(filter.children()[0].attributes()[0].local_name(), "value");
    assert_eq!(filter.children()[0].attributes()[0].value(), "y");

    let written = first.to_xml().unwrap();
    let out = String::from_utf8(written.clone()).unwrap();
    assert!(out.contains("urn:example:cpix:filter"), "{out}");
    assert!(out.contains("mode=\"x\""), "{out}");
    assert!(out.contains("value=\"y\""), "{out}");
    let second = parse(&written, &limits()).unwrap();
    assert_eq!(first.usage_rules(), second.usage_rules());
    let again = &second.usage_rules()[0].unknown_filters[0];
    assert_eq!(again.local_name(), "CustomFilter");
    assert_eq!(again.namespace_uri(), Some("urn:example:cpix:filter"));
    assert_eq!(again.attributes()[0].local_name(), "mode");
    assert_eq!(again.attributes()[0].value(), "x");
    assert_eq!(again.children()[0].local_name(), "Param");
    assert_eq!(
        again.children()[0].namespace_uri(),
        Some("urn:example:cpix:filter")
    );
    assert_eq!(again.children()[0].attributes()[0].value(), "y");
}

fn with_filter_in_first_rule(filter: &str) -> Option<String> {
    let xml =
        String::from_utf8(std::fs::read(fixture_path("UsageRulesBasedOnLabels.xml")?).unwrap())
            .unwrap();
    let start = xml
        .find("<ContentKeyUsageRule")
        .expect("fixture has a usage rule");
    let end = xml[start..]
        .find("</ContentKeyUsageRule>")
        .expect("rule end")
        + start;
    Some(format!("{}{filter}{}", &xml[..end], &xml[end..]))
}

fn assert_stable_round_trip(edited: &str) -> broadcast_cpix::CpixDocument {
    let first = parse(edited.as_bytes(), &limits()).expect("parse edited vector");
    let written = first.to_xml().unwrap();
    let second = parse(&written, &limits()).unwrap();
    assert_eq!(first.usage_rules(), second.usage_rules());
    let rewritten = second.to_xml().unwrap();
    assert_eq!(
        String::from_utf8(rewritten).unwrap(),
        String::from_utf8(written).unwrap(),
        "write(parse(write(x))) must equal write(x)"
    );
    first
}

#[test]
fn cpix_and_no_namespace_unknown_filters_are_recorded_and_round_trip() {
    for (filter, uri) in [
        (r#"<CustomFilter v="x"/>"#, Some("urn:dashif:org:cpix")),
        (r#"<CustomFilter xmlns="" v="x"/>"#, None),
        (
            r#"<LabelFilter xmlns="urn:example:other" label="Audio"/>"#,
            Some("urn:example:other"),
        ),
    ] {
        let Some(edited) = with_filter_in_first_rule(filter) else {
            return;
        };
        let doc = assert_stable_round_trip(&edited);
        let rule = &doc.usage_rules()[0];
        assert_eq!(rule.unknown_filters.len(), 1, "{filter}");
        assert_eq!(rule.unknown_filters[0].namespace_uri(), uri, "{filter}");
        assert_eq!(
            rule.unknown_filters[0].attributes()[0].namespace_uri(),
            None
        );
    }
}

#[test]
fn unknown_filter_values_are_unescaped_and_written_back_escaped_once() {
    let Some(edited) = with_filter_in_first_rule(
        r#"<x:CustomFilter xmlns:x="urn:example:cpix:filter" xmlns:y="urn:example:y" mode="a&amp;b" y:q="&lt;&#65;&gt;" xml:lang="en">t&amp;u&#65;</x:CustomFilter>"#,
    ) else {
        return;
    };
    let doc = assert_stable_round_trip(&edited);
    let filter = &doc.usage_rules()[0].unknown_filters[0];
    assert_eq!(filter.attributes()[0].value(), "a&b");
    assert_eq!(
        filter.attributes()[1].namespace_uri(),
        Some("urn:example:y")
    );
    assert_eq!(filter.attributes()[1].value(), "<A>");
    assert_eq!(
        filter.attributes()[2].namespace_uri(),
        Some("http://www.w3.org/XML/1998/namespace")
    );
    assert_eq!(filter.text(), "t&uA");
    let out = String::from_utf8(doc.to_xml().unwrap()).unwrap();
    assert!(out.contains(r#"mode="a&amp;b""#), "{out}");
    assert!(out.contains(">t&amp;uA<"), "{out}");
    assert!(!out.contains("&amp;amp;"), "{out}");
}

#[test]
fn unknown_filter_namespace_uri_is_unescaped_once() {
    // Fuzz regression (transmux_cpix crash-392b4134): the namespace URI kept
    // its declaration's escaped text, so the writer escaped it a second time.
    let Some(edited) = with_filter_in_first_rule(
        r#"<x:F xmlns:x="urn:a&lt;b&#13;&#9;c&amp;d" a="&#9;&#10;&#13;"/>"#,
    ) else {
        return;
    };
    let doc = assert_stable_round_trip(&edited);
    let filter = &doc.usage_rules()[0].unknown_filters[0];
    assert_eq!(filter.namespace_uri(), Some("urn:a<b\r\tc&d"));
    assert_eq!(filter.attributes()[0].value(), "\t\n\r");
}

#[test]
fn unknown_filter_mixed_content_round_trips() {
    let Some(edited) = with_filter_in_first_rule(
        "<x:F xmlns:x=\"urn:example:f\">\n  lead <x:G a=\"1\">inner</x:G>\n  <H xmlns=\"\"/>\n</x:F>",
    ) else {
        return;
    };
    let doc = assert_stable_round_trip(&edited);
    let filter = &doc.usage_rules()[0].unknown_filters[0];
    assert_eq!(filter.children().len(), 2);
    assert_eq!(filter.children()[0].text(), "inner");
    assert_eq!(filter.children()[1].namespace_uri(), None);
}

#[test]
fn writer_output_preserves_element_and_attribute_sets() {
    use broadcast_common::xml::read_tree;
    use std::collections::BTreeSet;

    fn shape(e: &broadcast_common::xml::Elem<()>, out: &mut Vec<(String, BTreeSet<String>)>) {
        if e.ns_uri.as_deref() == Some(NS_DS) && e.name == "Signature" {
            return;
        }
        out.push((
            format!("{:?}/{}", e.ns_uri, e.name),
            e.attrs
                .iter()
                .map(|a| format!("{:?}/{}", a.ns_uri, a.name))
                .collect(),
        ));
        for c in &e.children {
            shape(c, out);
        }
    }

    fn tree(bytes: &[u8], limits: &Limits) -> broadcast_common::xml::Elem<()> {
        let utf8 = if bytes.starts_with(&[0xFF, 0xFE]) {
            let units = bytes[2..]
                .chunks_exact(2)
                .map(|p| u16::from_le_bytes([p[0], p[1]]));
            String::from_utf16(&units.collect::<Vec<_>>())
                .unwrap()
                .into_bytes()
        } else {
            bytes.to_vec()
        };
        read_tree::<()>(&utf8, "CPIX", &limits.xml).unwrap()
    }

    let Some(fixtures) = fixtures() else { return };
    for (name, bytes) in fixtures {
        let written = parse(&bytes, &limits())
            .unwrap_or_else(|e| panic!("{name}: {e}"))
            .to_xml()
            .unwrap();
        let mut a = Vec::new();
        let mut b = Vec::new();
        shape(&tree(&bytes, &limits()), &mut a);
        shape(&tree(&written, &limits()), &mut b);
        assert_eq!(a, b, "{name}: element/attribute sets changed");
    }
}

#[test]
fn writer_output_validates_against_cpix_xsd_when_xmllint_is_available() {
    if !process::require_tool("xmllint", "--version", "REQUIRE_XMLLINT") {
        return;
    }
    let Some(xsd) = test_fixtures::spec("dash/cpix/xsd/cpix.xsd", "broadcast-cpix xsd validation")
    else {
        return;
    };
    let Some(fixtures) = fixtures() else { return };
    for (name, bytes) in fixtures {
        let written = parse(&bytes, &limits()).unwrap().to_xml().unwrap();
        let scratch = scratch_file(&format!("cpix-{name}"), "xml");
        std::fs::write(&scratch, &written).unwrap();
        let out = output_bounded(
            std::process::Command::new(tool("xmllint"))
                .arg("--noout")
                .arg("--schema")
                .arg(&xsd)
                .arg(&scratch),
            Duration::from_secs(30),
        )
        .expect("run xmllint");
        assert!(
            out.status.success(),
            "{name} writer output failed schema validation: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

fn cert1_delivery_keys(vector: &'static str) -> Option<DeliveryKeys> {
    let d = doc(vector)?;
    let recipient = &d.delivery_data()[0];
    let cert_path = fixture_path("Cert1.pfx")?;
    let mut key_cmd = std::process::Command::new(tool("openssl"));
    key_cmd.args(["pkcs12", "-in"]).arg(&cert_path).args([
        "-passin",
        "pass:Cert1",
        "-nodes",
        "-nocerts",
    ]);
    let pem = openssl(&mut key_cmd);
    let pem_path = scratch_file("cpix-cert1", "pem");
    std::fs::write(&pem_path, &pem).unwrap();
    let document_key: [u8; 32] = rsa_unwrap(
        &pem_path,
        &recipient.document_key.cipher_value,
        "document key",
    )
    .try_into()
    .expect("32-byte document key");
    let mac_cipher = match recipient.mac_method.as_ref().unwrap() {
        MacMethod::EncryptedKey { encrypted_key, .. } => &encrypted_key.cipher_value,
        _ => panic!("fixture must carry an encrypted MAC key"),
    };
    Some(DeliveryKeys::new(
        document_key,
        rsa_unwrap(&pem_path, mac_cipher, "MAC key"),
    ))
}

#[test]
fn bad_mac_key_is_isolated_from_good_keys_with_real_cert1_keys() {
    if !openssl_present() {
        return;
    }
    let Some(d) = doc("Invalid_WrongMac.xml") else {
        return;
    };
    let Some(keys) = cert1_delivery_keys("Invalid_WrongMac.xml") else {
        return;
    };
    let bad_kid = d.content_keys()[0].kid;
    assert_eq!(bad_kid.to_string(), "5ad2b739-4f46-48df-9a44-aab8c35abf71");
    let cipher_value = match d.content_keys()[0].data.secret.as_ref().unwrap() {
        SecretValue::Encrypted { encrypted, .. } => encrypted.cipher_value.clone(),
        _ => panic!("fixture key must be encrypted"),
    };
    // The API is all-or-nothing: the first bad MAC stops the whole call, so
    // a corrected key appended after the published one cannot be returned
    // until the bad key is removed. Compute the good MAC with openssl as an
    // independent HMAC-SHA512 oracle over the real ciphertext; the published
    // document and its published MAC are never modified.
    let good_mac = openssl_hmac_sha512(keys.mac_key(), &cipher_value);
    let other_kid = kid("5ad2b739-4f46-48df-9a44-aab8c35abf72");
    let good = {
        let mut key = d.content_keys()[0].clone();
        key.kid = other_kid;
        match key.data.secret.as_mut().unwrap() {
            SecretValue::Encrypted { value_mac, .. } => *value_mac = Some(good_mac),
            _ => panic!("fixture key must be encrypted"),
        }
        key
    };
    let mut extended = d.clone();
    extended.push_content_key(good);
    let err = decrypt_content_key(&extended, 0, Some(&keys), TrustedTransport::attested())
        .expect_err("published MAC must fail");
    match err {
        Error::MacMismatch { kid: k, .. } => assert_eq!(k, bad_kid),
        other => panic!("expected MacMismatch, got {other:?}"),
    }
    // Removing the bad key leaves the corrected clone to decrypt normally.
    extended.content_keys_mut().remove(0);
    let recovered = decrypt_content_key(&extended, 0, Some(&keys), TrustedTransport::attested())
        .expect("good key must decrypt");
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].kid(), other_kid);
    assert_eq!(recovered[0].key().as_bytes().len(), 16);
}

fn openssl_hmac_sha512(key: &[u8], data: &[u8]) -> Vec<u8> {
    let input = scratch_file("cpix-hmac-in", "bin");
    std::fs::write(&input, data).unwrap();
    let mut cmd = std::process::Command::new(tool("openssl"));
    cmd.args([
        "dgst",
        "-sha512",
        "-mac",
        "HMAC",
        "-macopt",
        &format!("hexkey:{}", broadcast_common::hex::hex_encode(key)),
        "-binary",
    ])
    .arg(&input);
    openssl(&mut cmd)
}

#[test]
fn key_rotation_vectors_keep_every_clear_key_available() {
    for (name, expected) in [
        ("KeyRotationMultiKeySinglePeriod.xml", 2),
        ("KeyRotationMultiKeyMulitPeriod.xml", 4),
    ] {
        let Some(d) = doc(name) else { return };
        assert_eq!(d.content_keys().len(), expected, "{name} key count");
        assert_eq!(d.usage_rules().len(), expected, "{name} rule count");
        let kids: BTreeSet<String> = d.content_keys().iter().map(|k| k.kid.to_string()).collect();
        assert_eq!(kids.len(), expected, "{name} unique kids");
        assert!(
            d.content_keys()
                .iter()
                .all(|k| k.explicit_iv_is_legacy_text && k.data.secret.is_some()),
            "{name} must retain the UUID-text explicitIV warning and clear keys"
        );
        let recovered = decrypt_content_key(&d, 0, None, TrustedTransport::attested())
            .unwrap_or_else(|e| panic!("{name} clear keys: {e}"));
        assert_eq!(recovered.len(), expected, "{name} KeyMap count");
        assert_eq!(
            recovered
                .iter()
                .map(|k| k.kid().to_string())
                .collect::<BTreeSet<_>>(),
            kids,
            "{name} KeyMap kids"
        );
    }
}

#[test]
fn absent_document_key_algorithm_is_not_invented_by_the_writer() {
    // Fuzz regression (transmux_cpix crash-e05bccd5): a recipient whose
    // DocumentKey has no Algorithm attribute was written back with the
    // nested EncryptionMethod's algorithm, so the re-parsed model differed.
    let Some(path) = fixture_path("EncryptedContentKeysWithMultipleRecipients.xml") else {
        return;
    };
    let xml = String::from_utf8(std::fs::read(path).unwrap()).unwrap();
    let needle = "<DocumentKey Algorithm=\"";
    let second = xml
        .match_indices(needle)
        .nth(1)
        .expect("second recipient")
        .0;
    let close = xml[second..].find('>').unwrap() + second;
    let edited = format!("{}<DocumentKey{}", &xml[..second], &xml[close..]);
    let first = parse(edited.as_bytes(), &limits()).unwrap();
    assert_eq!(first.delivery_data()[1].document_key_data.algorithm, None);
    assert!(
        first.delivery_data()[0]
            .document_key_data
            .algorithm
            .is_some()
    );
    let written = first.to_xml().unwrap();
    let mut first = first;
    first.clear_signatures();
    let second = parse(&written, &limits()).unwrap();
    assert_eq!(first, second);
    assert_eq!(second.to_xml().unwrap(), written);
}

#[test]
fn legacy_explicit_iv_text_is_written_back_as_uuid_text() {
    let Some(d) = doc("KeyRotationMultiKeySinglePeriod.xml") else {
        return;
    };
    let out = String::from_utf8(d.to_xml().unwrap()).unwrap();
    assert!(
        out.contains(r#"explicitIV="f45bcebb-f0df-4a34-bf4e-c24edfcf6289""#),
        "{out}"
    );
    assert_eq!(
        parse(out.as_bytes(), &limits()).unwrap().content_keys(),
        d.content_keys()
    );
}

#[test]
fn plain_value_with_delivery_data_is_refused() {
    let xml = r#"<CPIX xmlns="urn:dashif:org:cpix" xmlns:pskc="urn:ietf:params:xml:ns:keyprov:pskc" xmlns:enc="http://www.w3.org/2001/04/xmlenc#"><DeliveryDataList><DeliveryData><MACMethod Algorithm="http://www.w3.org/2001/04/xmldsig-more#hmac-sha512"><pskc:MACKeyReference>key-ref</pskc:MACKeyReference></MACMethod><DocumentKey><Data><pskc:Secret><pskc:EncryptedValue><enc:EncryptionMethod Algorithm="http://www.w3.org/2001/04/xmlenc#rsa-oaep-mgf1p"/><enc:CipherData><enc:CipherValue>AA==</enc:CipherValue></enc:CipherData></pskc:EncryptedValue></pskc:Secret></Data></DocumentKey></DeliveryData></DeliveryDataList><ContentKeyList><ContentKey kid="bd5adf51-cf04-410f-aac3-ec63a69e929e"><Data><pskc:Secret><pskc:PlainValue>3rWoHYasQubO6HbJGrGtLw==</pskc:PlainValue></pskc:Secret></Data></ContentKey></ContentKeyList></CPIX>"#;
    let d = parse(xml.as_bytes(), &limits()).expect("parse mixed document");
    assert_eq!(d.delivery_data().len(), 1);
    assert!(matches!(
        d.content_keys()[0].data.secret,
        Some(SecretValue::Plain { .. })
    ));
    let err = decrypt_content_key(
        &d,
        0,
        Some(&DeliveryKeys::new([0; 32], vec![0; 64])),
        TrustedTransport::attested(),
    )
    .expect_err("clear key with delivery data must fail");
    assert!(
        matches!(err, Error::PlainValueWithDeliveryData { .. }),
        "expected PlainValueWithDeliveryData, got {err:?}"
    );
}

#[test]
fn decrypt_requires_a_mandatory_transport_attestation() {
    type DecryptFn = fn(
        &broadcast_cpix::CpixDocument,
        usize,
        Option<&DeliveryKeys>,
        TrustedTransport,
    ) -> Result<Vec<DecryptedKey>, Error>;
    let signature: DecryptFn = decrypt_content_key;
    let Some(d) = doc("ClearContentKeysOnly.xml") else {
        return;
    };
    let keys = signature(&d, 0, None, TrustedTransport::attested())
        .expect("attested transport admits clear keys");
    assert_eq!(keys.len(), d.content_keys().len());
}

#[test]
fn bogus_signature_does_not_replace_transport_attestation() {
    let Some(path) = fixture_path("ClearContentKeysOnly.xml") else {
        return;
    };
    let text = std::fs::read_to_string(path)
        .expect("read clear fixture")
        .replace(
            "</CPIX>",
            r#"<ds:Signature xmlns:ds="http://www.w3.org/2000/09/xmldsig#"/></CPIX>"#,
        );
    let d = parse(text.as_bytes(), &limits()).expect("parse document with bogus signature");
    assert_eq!(d.signatures().len(), 1);
    let signed_keys = decrypt_content_key(&d, 0, None, TrustedTransport::attested())
        .expect("attested transport admits the signed document");
    let Some(unsigned) = doc("ClearContentKeysOnly.xml") else {
        return;
    };
    assert!(unsigned.signatures().is_empty());
    let unsigned_keys = decrypt_content_key(&unsigned, 0, None, TrustedTransport::attested())
        .expect("attested transport admits the unsigned document");
    assert_eq!(
        signed_keys, unsigned_keys,
        "a recorded signature changes nothing"
    );
}

#[test]
fn explicit_iv_legacy_flag_is_part_of_content_key_equality() {
    let k = kid("bd5adf51-cf04-410f-aac3-ec63a69e929e");
    let mut plain = broadcast_cpix::model::ContentKey::new(k);
    let mut legacy = plain.clone();
    legacy.explicit_iv_is_legacy_text = true;
    assert_ne!(plain, legacy, "the parse warning must be part of identity");
    plain.explicit_iv_is_legacy_text = true;
    assert_eq!(plain, legacy);
}

#[test]
fn an_attested_unsigned_document_decrypts() {
    let Some(d) = doc("ClearContentKeysOnly.xml") else {
        return;
    };
    assert!(d.signatures().is_empty(), "fixture must be unsigned");
    let keys = decrypt_content_key(&d, 0, None, TrustedTransport::attested())
        .expect("explicit trusted transport admits the document");
    assert_eq!(keys.len(), d.content_keys().len());
}

#[test]
fn unknown_filters_keep_recognised_namespaces_and_bound_the_others() {
    let doc = |uri: &str, filters: &str| {
        format!(
            r#"<CPIX xmlns="urn:dashif:org:cpix" xmlns:ds="{NS_DS}" xmlns:x="{uri}"><ContentKeyUsageRuleList><ContentKeyUsageRule kid="0fc0ab4c-1c3e-4e5b-8b57-6f1c3a7e9d01">{filters}</ContentKeyUsageRule></ContentKeyUsageRuleList></CPIX>"#
        )
    };
    let parsed = broadcast_cpix::parse_str(
        &doc("urn:x", r#"<New/><ds:New x:a="1"/><x:New ds:a="1"/>"#),
        &limits(),
    )
    .unwrap();
    let filters = &parsed.usage_rules()[0].unknown_filters;
    let namespaces: Vec<_> = filters.iter().map(|f| f.namespace_uri()).collect();
    assert_eq!(
        namespaces,
        [Some("urn:dashif:org:cpix"), Some(NS_DS), Some("urn:x")]
    );
    let xml = parsed.to_xml().unwrap();
    assert_eq!(parse(xml.as_ref(), &limits()).unwrap(), parsed);

    let embedded = Limits::for_profile(broadcast_cpix::Profile::Embedded);
    let short = doc(&"u".repeat(600), &"<x:a/>".repeat(50));
    let parsed = broadcast_cpix::parse_str(&short, &embedded).unwrap();
    assert_eq!(parsed.usage_rules()[0].unknown_filters.len(), 50);

    let mut nothing_kept = limits();
    nothing_kept.xml = nothing_kept
        .xml
        .with_max_namespace_ratio(0)
        .with_namespace_floor_bytes(0);
    broadcast_cpix::parse_str(&doc("urn:x", r#"<New/><ds:New ds:a="1"/>"#), &nothing_kept)
        .expect("the namespaces CPIX defines are not counted");

    let hostile = doc(&"u".repeat(20_000), &"<x:a/>".repeat(3_000));
    match broadcast_cpix::parse_str(&hostile, &limits()) {
        Err(broadcast_cpix::Error::Xml(broadcast_common::xml::XmlError::Limit(e))) => {
            assert_eq!(e.what, "namespace_bytes");
        }
        other => panic!("expected the namespace bound, got {other:?}"),
    }
}
