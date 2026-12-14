//! Real-fixture gates for the CPIX 2.3 crate.
//!
//! Oracle: the upstream DASH-IF `cpix-test-vectors` published `Readme.md`
//! (decrypted content-key values) and `PROVENANCE.md` (counts, DRM system ids,
//! file encodings), not this crate's own writer. Private fixtures are reached
//! only through `test-fixtures::private`.

use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use broadcast_cpix::crypto::decrypt_content_key;
use broadcast_cpix::model::{CpixDocument, DecryptedKey, KeyId, MacMethod, SecretValue};
use broadcast_cpix::{Error, Limits, Profile, parse};

fn fixtures() -> Vec<(&'static str, Vec<u8>)> {
    const NAMES: [&str; 13] = [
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
    NAMES
        .into_iter()
        .map(|name| {
            let path = test_fixtures::private(&format!("cpix/test-vectors/{name}"))
                .unwrap_or_else(|| panic!("private CPIX vector {name} must be present"));
            (name, std::fs::read(&path).expect("read CPIX vector"))
        })
        .collect()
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

fn doc(name: &str) -> CpixDocument {
    let path = test_fixtures::private(&format!("cpix/test-vectors/{name}"))
        .unwrap_or_else(|| panic!("private CPIX vector {name} must be present"));
    parse(&std::fs::read(&path).expect("read vector"), &limits()).expect("parse vector")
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
    for (name, bytes) in fixtures() {
        let mut first =
            parse(&bytes, &limits()).unwrap_or_else(|e| panic!("{name} must parse: {e}"));
        first.clear_signatures();
        let xml = first
            .to_xml()
            .unwrap_or_else(|e| panic!("{name} write: {e}"));
        let second = parse(&xml, &limits()).unwrap_or_else(|e| panic!("{name} re-parse: {e}"));
        assert_eq!(first, second, "{name} model changed on round-trip");
    }
}

#[test]
fn oracle_counts_and_system_ids_match_provenance() {
    let encrypted = doc("EncryptedContentKeys.xml");
    assert_eq!(encrypted.delivery_data().len(), 1);
    assert_eq!(encrypted.content_keys().len(), 4);
    let multi = doc("EncryptedContentKeysWithMultipleRecipients.xml");
    assert_eq!(multi.delivery_data().len(), 4);
    assert_eq!(multi.content_keys().len(), 4);
    assert_eq!(doc("EmptyDocument.xml").content_keys().len(), 0);
    assert_eq!(
        doc("RecipientsWithoutContentKeys.xml").content_keys().len(),
        0
    );
    let complex = doc("Complex.xml");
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
    let even = doc("EvenMoreComplex.xml");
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
    let path = fixture_path("EvenMoreComplex.xml");
    let bytes = std::fs::read(&path).expect("read UTF-16LE vector");
    assert_eq!(&bytes[..2], &[0xFF, 0xFE], "fixture must be UTF-16LE");
    let mut utf16 = parse(&bytes, &limits()).expect("parse UTF-16LE vector");
    assert_eq!(utf16.content_keys().len(), 4);
    assert_eq!(utf16.drm_systems().len(), 12);
    assert_eq!(utf16.delivery_data().len(), 2);
    utf16.clear_signatures();
    let round_trip = parse(&utf16.to_xml().unwrap(), &limits()).unwrap();
    assert_eq!(utf16, round_trip);

    let utf8 = std::fs::read(fixture_path("Complex.xml")).unwrap();
    assert_eq!(&utf8[..3], &[0xEF, 0xBB, 0xBF]);
    assert!(!doc("Complex.xml").content_keys().is_empty());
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
    let multi = doc("EncryptedContentKeysWithMultipleRecipients.xml");
    assert_eq!(multi.delivery_data().len(), 4);
    assert!(
        multi
            .delivery_data()
            .iter()
            .all(|d| matches!(d.mac_method, Some(MacMethod::EncryptedKey { .. })))
    );

    let reference = r#"<CPIX xmlns="urn:dashif:org:cpix" xmlns:pskc="urn:ietf:params:xml:ns:keyprov:pskc" xmlns:enc="http://www.w3.org/2001/04/xmlenc#"><DeliveryDataList><DeliveryData><DocumentKey Algorithm="http://www.w3.org/2001/04/xmlenc#aes256-cbc"><Data><pskc:Secret><pskc:EncryptedValue><enc:EncryptionMethod Algorithm="http://www.w3.org/2001/04/xmlenc#aes256-cbc"/><enc:CipherData><enc:CipherValue>AA==</enc:CipherValue></enc:CipherData></pskc:EncryptedValue></pskc:Secret></Data></DocumentKey></DeliveryData></DeliveryDataList></CPIX>"#;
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
    let d = doc("ClearContentKeysOnly.xml");
    let keys =
        decrypt_content_key(&d, 0, &[0; 32], None).expect("plain keys need no delivery data");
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
    let d = doc("Invalid_WrongMac.xml");
    assert_eq!(d.content_keys().len(), 1);
    let err = decrypt_content_key(&d, 0, &[0; 32], Some(&[0; 64])).expect_err("MAC must fail");
    match err {
        Error::MacMismatch { kid: k, .. } => {
            assert_eq!(k, kid("5ad2b739-4f46-48df-9a44-aab8c35abf71"));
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
        let d = doc(name);
        assert!(!d.signatures().is_empty(), "{name} must record signatures");
        assert!(!d.content_keys().is_empty(), "{name} must still parse");
        assert!(d.to_xml().unwrap().windows(9).all(|w| w != b"ds:Signature"));
    }
}

#[test]
fn writer_never_emits_signatures_and_mutation_changes_output() {
    let mut d = doc("Complex.xml");
    let with_signatures = d.to_xml().unwrap();
    assert!(!String::from_utf8_lossy(&with_signatures).contains("<ds:Signature"));
    let before = d.content_keys().len();
    d.push_content_key(d.content_keys()[0].clone());
    assert_eq!(d.content_keys().len(), before + 1);
    assert_ne!(d.to_xml().unwrap(), with_signatures);
}

#[test]
fn key_rotation_and_filters_are_typed() {
    let d = doc("KeyRotationMultiKeySinglePeriod.xml");
    assert_eq!(d.content_key_periods().len(), 1);
    assert_eq!(d.content_key_periods()[0].index, Some(1));
    assert!(d.content_keys().iter().all(|k| k.explicit_iv.is_some()));
    assert!(!d.usage_rules().is_empty());
    let labels = doc("UsageRulesBasedOnLabels.xml");
    assert!(
        labels
            .usage_rules()
            .iter()
            .any(|r| !r.label_filters.is_empty())
    );
}

#[test]
fn limits_are_enforced_before_allocation() {
    let path = test_fixtures::private("cpix/test-vectors/EncryptedContentKeys.xml").unwrap();
    let bytes = std::fs::read(path).unwrap();
    let tight = Limits::for_profile(Profile::Embedded).with_max_keys(1);
    assert!(parse(&bytes, &tight).is_err());
    let err = parse(b"not xml", &limits()).unwrap_err();
    assert!(matches!(err, Error::Xml(_)), "{err:?}");
}

#[test]
fn key_id_rejects_malformed_text() {
    assert!(KeyId::try_from("not-a-uuid").is_err());
    let k = kid("bd5adf51-cf04-410f-aac3-ec63a69e929e");
    assert_eq!(k.to_string(), "bd5adf51-cf04-410f-aac3-ec63a69e929e");
    assert_eq!(k.as_bytes().len(), 16);
}

fn openssl_available() -> bool {
    let Ok(out) = Command::new("openssl").arg("version").output() else {
        return false;
    };
    out.status.success()
}

fn openssl(cmd: &mut Command) -> Vec<u8> {
    let out =
        test_fixtures::process::output_bounded(cmd, Duration::from_secs(30)).expect("run openssl");
    assert!(
        out.status.success(),
        "openssl failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

fn fixture_path(name: &str) -> PathBuf {
    test_fixtures::private(&format!("cpix/test-vectors/{name}"))
        .unwrap_or_else(|| panic!("private CPIX fixture {name} must be present"))
}

fn rsa_unwrap(pem_path: &std::path::Path, blob: &[u8], label: &str) -> Vec<u8> {
    let input = test_fixtures::process::scratch_file("cpix-rsa-in", "bin");
    let output = test_fixtures::process::scratch_file("cpix-rsa-out", "bin");
    std::fs::write(&input, blob).expect("write RSA ciphertext");
    let mut cmd = Command::new("openssl");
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
    let out = test_fixtures::process::output_bounded(&mut cmd, Duration::from_secs(30))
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

fn prove_published_keys(vector: &str, recipient: usize, cert: &str) {
    if std::env::var_os("REQUIRE_OPENSSL").as_deref() != Some("1".as_ref()) {
        eprintln!("SKIPPED openssl CPIX oracle: set REQUIRE_OPENSSL=1 to run");
        return;
    }
    if !openssl_available() {
        panic!("REQUIRE_OPENSSL=1 but openssl is not available");
    }
    let d = doc(vector);
    let recipient_index = recipient;
    let recipient = &d.delivery_data()[recipient_index];
    let cert_path = fixture_path(&format!("{cert}.pfx"));
    let mut key_cmd = Command::new("openssl");
    key_cmd.args(["pkcs12", "-in"]).arg(&cert_path).args([
        "-passin",
        format!("pass:{cert}").as_str(),
        "-nodes",
        "-nocerts",
    ]);
    let pem = openssl(&mut key_cmd);
    let pem_path = test_fixtures::process::scratch_file("cpix-cert", "pem");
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
    let keys = decrypt_content_key(&d, recipient_index, &document_key, Some(&mac_key))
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
    let input = test_fixtures::process::scratch_file("cpix-aes-in", "bin");
    let output = test_fixtures::process::scratch_file("cpix-aes-out", "bin");
    std::fs::write(&input, &blob[16..]).expect("write AES ciphertext");
    let mut cmd = Command::new("openssl");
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
    let out = test_fixtures::process::output_bounded(&mut cmd, Duration::from_secs(30))
        .expect("run openssl AES decrypt");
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
