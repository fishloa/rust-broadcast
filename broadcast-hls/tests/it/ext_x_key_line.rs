//! `MediaKey::to_tag_line` — the typed `#EXT-X-KEY` line (RFC 8216 §4.3.2.4):
//! the renderer's output re-parses into the same typed key, and an
//! unrepresentable attribute value is refused.

use broadcast_hls::{AttrValue, EncryptionMethod, Error, KEY_MATERIAL_LEN, MediaKey, MediaPlaylist};

fn fairplay() -> MediaKey {
    MediaKey {
        method: EncryptionMethod::SampleAes,
        uri: Some("skd://asset-42".to_string()),
        iv: None,
        keyformat: Some("com.apple.streamingkeydelivery".to_string()),
        keyformatversions: Some("1".to_string()),
        extra_attrs: vec![],
    }
}

fn aes128() -> MediaKey {
    let mut iv = [0u8; KEY_MATERIAL_LEN];
    iv[KEY_MATERIAL_LEN - 1] = 1;
    MediaKey {
        method: EncryptionMethod::Aes128,
        uri: Some("https://keyserver.example.com/key".to_string()),
        iv: Some(iv),
        keyformat: None,
        keyformatversions: None,
        extra_attrs: vec![],
    }
}

fn wrapped(line: &str) -> String {
    format!(
        "#EXTM3U\n#EXT-X-VERSION:5\n#EXT-X-TARGETDURATION:4\n\
         #EXT-X-MEDIA-SEQUENCE:0\n{line}\n#EXTINF:4.0,\ns0.ts\n#EXT-X-ENDLIST\n"
    )
}

#[test]
fn rendered_line_is_exact() {
    assert_eq!(
        fairplay().to_tag_line().unwrap(),
        "#EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"skd://asset-42\",\
         KEYFORMAT=\"com.apple.streamingkeydelivery\",KEYFORMATVERSIONS=\"1\""
    );
    assert_eq!(
        aes128().to_tag_line().unwrap(),
        "#EXT-X-KEY:METHOD=AES-128,URI=\"https://keyserver.example.com/key\",\
         IV=0x00000000000000000000000000000001"
    );
    for method in [
        EncryptionMethod::None,
        EncryptionMethod::Aes128,
        EncryptionMethod::SampleAes,
        EncryptionMethod::SampleAesCtr,
        EncryptionMethod::Aes256Gcm,
    ] {
        let key = MediaKey {
            method,
            uri: None,
            iv: None,
            keyformat: None,
            keyformatversions: None,
            extra_attrs: vec![],
        };
        assert_eq!(
            key.to_tag_line().unwrap(),
            format!("#EXT-X-KEY:METHOD={}", method.name())
        );
    }
}

#[test]
fn rendered_line_reparses_through_media_playlist() {
    let ctr = MediaKey {
        method: EncryptionMethod::SampleAesCtr,
        uri: Some("skd://ctr".to_string()),
        iv: None,
        keyformat: Some("com.apple.streamingkeydelivery".to_string()),
        keyformatversions: Some("1".to_string()),
        extra_attrs: vec![(
            "KEYID".to_string(),
            AttrValue::bare("0x00112233445566778899aabbccddeeff").unwrap(),
        )],
    };
    for key in [fairplay(), aes128(), ctr] {
        let line = key.to_tag_line().unwrap();
        let parsed = MediaPlaylist::parse(&wrapped(&line)).unwrap();
        let keys = parsed.segment_keys().unwrap();
        assert_eq!(keys, vec![Some(key)], "line {line:?} re-parsed differently");
        let rendered = parsed.render_segment(0).unwrap();
        assert!(
            rendered.contains(&line),
            "re-render lost the line: {rendered}"
        );
    }
}

#[test]
fn parse_renders_back_byte_identically() {
    for key in [fairplay(), aes128()] {
        let line = key.to_tag_line().unwrap();
        let value = line
            .strip_prefix("#EXT-X-KEY:")
            .expect("the renderer emits the tag prefix");
        assert_eq!(MediaKey::parse(value).unwrap(), key);
    }
}

#[test]
fn injection_is_rejected_not_rendered() {
    let mut key = fairplay();
    key.uri = Some("skd://asset\"\r\n#EXT-X-ENDLIST".to_string());
    assert!(matches!(
        key.to_tag_line(),
        Err(Error::InvalidAttrValue { .. })
    ));

    let mut key = fairplay();
    key.keyformatversions = Some("1\"\n#EXT-X-ENDLIST".to_string());
    assert!(matches!(
        key.to_tag_line(),
        Err(Error::InvalidAttrValue { .. })
    ));
}
