use broadcast_core::cenc::CencScheme;
use broadcast_cpix::CpixDocument;
use broadcast_cpix::model::{ContentKey, EncryptedValue, KeyData, KeyId, SecretValue};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let kid = KeyId::try_from("bd5adf51-cf04-410f-aac3-ec63a69e929e")?;
    let mut doc = CpixDocument::new();
    let key = ContentKey::new(kid)
        .with_id("video")
        .with_common_encryption_scheme(CencScheme::Cenc)
        .with_data(KeyData::new().with_secret(SecretValue::Encrypted {
            encrypted: EncryptedValue::new(
                "http://www.w3.org/2001/04/xmlenc#aes256-cbc",
                vec![0; 48],
            ),
            value_mac: Some(vec![0; 64]),
        }));
    doc.push_content_key(key);
    doc.set_version("2.3");
    let xml = doc.to_xml()?;
    print!("{}", String::from_utf8(xml)?);
    Ok(())
}
