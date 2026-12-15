//! Build a CPIX key-server request: key ids and signalling only.
//!
//! The recipient X.509 certificate (base64 DER) and the RSA-wrapped document
//! key blob come from the caller via `CPIX_CERT_DER_B64` and
//! `CPIX_DOCUMENT_KEY_B64`. They default to the published DASH-IF Cert1
//! certificate and an empty document-key placeholder so the example runs with
//! no arguments; a production caller must supply its own values. No content
//! key bytes, MAC key bytes or fabricated encrypted values are emitted.
//!
//! `DocumentKey@Algorithm` is the symmetric AES256-CBC request value observed
//! in `private/specs-verified/dash/cpix/cpix-2.3-key-data-structure.md`
//! §DeliveryData/DocumentKey; the nested `EncryptionMethod@Algorithm` remains
//! the RSA-OAEP-MGF1P wrapping mandated by
//! `private/specs-verified/dash/cpix/cpix-2.3-dashif.md` §9.4. The XSD marks
//! `KeyType@Algorithm` optional, so no other placeholder is required.

use broadcast_cpix::CpixDocument;
use broadcast_cpix::model::{
    ContentKey, DeliveryData, DrmSystem, EncryptedValue, KeyData, KeyId, KeyPeriodFilter,
    MacMethod, UsageRule, X509Certificate,
};

const RSA_OAEP_MGF1P: &str = "http://www.w3.org/2001/04/xmlenc#rsa-oaep-mgf1p";
const AES256_CBC: &str = "http://www.w3.org/2001/04/xmlenc#aes256-cbc";
const HMAC_SHA512: &str = "http://www.w3.org/2001/04/xmldsig-more#hmac-sha512";
/// Published DASH-IF CPIX test-vector Cert1 (base64 DER), used only as the
/// no-argument default; real callers supply their own certificate.
const DEFAULT_CERT_DER_B64: &str = "MIIFHzCCAwegAwIBAgIQOUR2UTpsGLxKca7jlNOzQDANBgkqhkiG9w0BAQ0FADAgMR4wHAYDVQQDExVDUElYIEV4YW1wbGUgRW50aXR5IDEwHhcNMTYwODExMDcyMTMxWhcNMzkxMjMxMjM1OTU5WjAgMR4wHAYDVQQDExVDUElYIEV4YW1wbGUgRW50aXR5IDEwggIiMA0GCSqGSIb3DQEBAQUAA4ICDwAwggIKAoICAQCrNH2BTPt13OcVznobk3xTWLLKb5zeglDNmr5ovZ8KJcV1Ibd32MkxAG7mf5nvEqxT2aDI8L4PB9HZmLvOTBHvLt38VY/jkEGQzsycYyrLLUxJoFGSRNNAQJP88aZy2D3E0W+pPYJedXNZ/7+cX5uYCufTqfwmfRu2FBrZFs4s1WI1UFqDdORYhCqlSrnqWfFKbZkbUenc/YrGDJmhrSC1hDZERilDiWAK/9sE3G9/nQLuwLEnBD10/hekg1HVyAWzCF0t03Y2e6ddBOYZbLlaib5BoaM8lZpJuis3VUd74h54sylyDI+b8rHzqwq+FpbyO+OjU0lLJ1mWfkYjNJBwMViXigNF6KK8NgYjXG02NUbxXyeer9tiORWbadsWaNrVD8uR7IZ457yYEGLGxbGO0DKicda4Fa1u+T8ZIIiZNgEoSLULlftXR4gNvKp5N3AHW+QDK+z1hai8AYaZt2R7+xj0mYA2Ek2qYIPLxI1IDMHJCZbjNK/Pfh70HvZ48GoGEtbNINbl0cQCy/IyDKdoullfaSNSK1cbaJXY8PBAxFs9rRIM4iQFPPqW2Uq+nrBdZwjAEM/kXQ1q6QMwsszxPjbGjbC3oXXW/3AsU8K9tHh/dMifAathdzyb0C/rQsjXQUPnKI9MJAb9sjktXGoX6gIdAyGd++2txtzo/dpSpQIDAQABo1UwUzBRBgNVHQEESjBIgBA+TVN76ax88utZ3FhloYo3oSIwIDEeMBwGA1UEAxMVQ1BJWCBFeGFtcGxlIEVudGl0eSAxghA5RHZROmwYvEpxruOU07NAMA0GCSqGSIb3DQEBDQUAA4ICAQBsTD35Xdprq9dQKYXObX96QZCMfd5oFDQCK9/43+w6eyhsbPNjyE2EwlCUMtJfgRwbnc5OzzGSss8jgQcdx6ZI5hfilE+aDBFTO7XgSvCM4oEQ4FWNtkgIpYaB6iAsZEarf31kR6MiRRfSqfLk/Pg+9wB9vuSSNYxQAjnNYtSM/+3DzKhJZ6ZoTxTYAmFrZF9E2XTY5eLwM8Fvnpe2lss8bjuE9UM1qj5PutiPzZQWSSFTxr99ylNWQFt2YmpIzWfAedOF1AL1g8K5z3eLn2B6xG0ZkgaFNsnKYR6L8ei0eCVKFxMB0UPXfSx0Z2DloPudII7L5dYFQrAB52GT3PDS+rHlfhmQ8uZ7nCi+a3h3XopuaDjv9I2KbnMZh7vY7twbVNXyz+pIs9lh49ol6w+Hjufwfj9+maMvfuRnCP/m9oyT/qnwvOBX6FDu8qEr0TXRGkdYS8NIol/V3IKgKrc5+eo/4wqCqUePUz0ZmiCbtjIOu7kun2HYMyu2crLaO9BH1usS5UGdrYCyg/0vukIylcYwAPc3HpeIt2yaCdMKJf/GhP+E0QlYTuPo7Bx4+00j7B33w36LFEbC3pxaWqltZ8Iy4tHl0rmcer/p1gGrRZTkqOQ7zqCl7xWjGK82bh5TooT7hDBTMVcgRRTYwUy4gnY4TgXERovhHQwgGKrhxw==";

fn env(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.to_owned())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cert_b64 = env("CPIX_CERT_DER_B64", DEFAULT_CERT_DER_B64);
    let wrapped_document_key = env("CPIX_DOCUMENT_KEY_B64", "");
    let cert_der = broadcast_common::base64::base64_decode_strict(&cert_b64)?;
    let document_key_cipher =
        broadcast_common::base64::base64_decode_strict(&wrapped_document_key)?;
    let document_key = EncryptedValue::new(RSA_OAEP_MGF1P, document_key_cipher);

    let mut doc = CpixDocument::new();
    doc.set_version("2.3");

    // Key-server request: every key is identified, but no key data is sent.
    let kids = [
        "bd5adf51-cf04-410f-aac3-ec63a69e929e",
        "d2920429-87ab-41e6-a4c5-a8c836b6312e",
    ];
    for kid in kids {
        let kid = KeyId::try_from(kid)?;
        // `KeyData::new()` deliberately leaves `secret` as `None`.
        doc.push_content_key(
            ContentKey::new(kid).with_data(KeyData::new().with_id(kid.to_string())),
        );
    }

    let system_id = KeyId::try_from("edef8ba9-79d6-4ace-a3c8-27dcd51d21ed")?;
    let first_kid = KeyId::try_from(kids[0])?;
    doc.push_drm_system(DrmSystem::new(system_id, first_kid));
    let mut rule = UsageRule::new(first_kid);
    rule.push_key_period_filter(KeyPeriodFilter::new("now"));
    doc.push_usage_rule(rule);

    let mut document_key_data = KeyData::new();
    document_key_data.algorithm = Some(AES256_CBC.to_owned());
    let delivery = DeliveryData::new(X509Certificate::from_der(&cert_der), document_key)
        .with_document_key_data(document_key_data)
        .with_mac_method(MacMethod::KeyReference {
            algorithm: HMAC_SHA512.to_owned(),
            reference: env("CPIX_MAC_KEY_REFERENCE", "recipient-1-mac-key"),
        })
        .with_id("recipient-1");
    doc.push_delivery_data(delivery);

    let xml = doc.to_xml()?;
    // Sanity-check that our own reader can consume a request with no key data.
    let limits = broadcast_cpix::Limits::for_profile(broadcast_cpix::Profile::Server);
    let parsed = broadcast_cpix::parse(&xml, &limits)?;
    assert!(
        parsed
            .content_keys()
            .iter()
            .all(|k| k.data.secret.is_none())
    );
    print!("{}", String::from_utf8(xml)?);
    Ok(())
}
