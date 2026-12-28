//! `MediaKey::to_tag_line` — the typed `#EXT-X-KEY` line (RFC 8216 §4.3.2.4):
//! the renderer's output re-parses into the same typed key, and an
//! unrepresentable attribute value is refused.

use broadcast_hls::{
    EncryptionMethod, Error, KEYFORMAT_IDENTITY, MediaKey, MediaPlaylist, SharedKey,
};

fn fairplay() -> MediaKey {
    key("#EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"skd://asset-42\",\
         KEYFORMAT=\"com.apple.streamingkeydelivery\",KEYFORMATVERSIONS=\"1\"")
}

fn aes128() -> MediaKey {
    key(
        "#EXT-X-KEY:METHOD=AES-128,URI=\"https://keyserver.example.com/key\",\
         IV=0x00000000000000000000000000000001",
    )
}

fn key(line: &str) -> MediaKey {
    MediaKey::parse(
        line.strip_prefix("#EXT-X-KEY:")
            .expect("a key line carries the tag prefix"),
    )
    .expect("a rendered key line parses back")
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
    let mut methods: Vec<&str> = Vec::new();
    for method in [
        EncryptionMethod::None,
        EncryptionMethod::Aes128,
        EncryptionMethod::SampleAes,
        EncryptionMethod::SampleAesCtr,
        EncryptionMethod::Aes256Gcm,
    ] {
        let drawn = MediaPlaylist::parse(
            &wrapped(&format!("#EXT-X-KEY:METHOD={}", method.name())),
            &crate::support::limits(),
        )
        .unwrap()
        .segments[0]
            .pre_tags
            .join("");
        let value = drawn
            .strip_prefix("#EXT-X-KEY:")
            .expect("the parsed segment carries its key line");
        let line = MediaKey::parse(value).unwrap().to_tag_line().unwrap();
        assert_eq!(line, format!("#EXT-X-KEY:METHOD={}", method.name()));
        methods.push(method.name());
    }
    assert_eq!(
        methods,
        [
            "NONE",
            "AES-128",
            "SAMPLE-AES",
            "SAMPLE-AES-CTR",
            "AES-256-GCM"
        ]
    );
}

#[test]
fn rendered_line_reparses_through_media_playlist() {
    let ctr = concat!(
        "#EXT-X-KEY:METHOD=SAMPLE-AES-CTR,URI=\"skd://ctr\",",
        "KEYFORMAT=\"com.apple.streamingkeydelivery\",KEYFORMATVERSIONS=\"1\",",
        "KEYID=0x00112233445566778899aabbccddeeff",
    );
    for line in [
        fairplay().to_tag_line().unwrap(),
        aes128().to_tag_line().unwrap(),
        ctr.to_string(),
    ] {
        let key = MediaKey::parse(
            line.strip_prefix("#EXT-X-KEY:")
                .expect("the renderer emits the tag prefix"),
        )
        .unwrap();
        let line = key.to_tag_line().unwrap();
        let parsed = MediaPlaylist::parse(&wrapped(&line), &crate::support::limits()).unwrap();
        let keyformat = key.keyformat.as_deref().unwrap_or(KEYFORMAT_IDENTITY);
        let open = parsed.open_segment_key();
        if keyformat == KEYFORMAT_IDENTITY {
            assert_eq!(
                open.unwrap(),
                Some(SharedKey::new(key)),
                "line {line:?} re-parsed"
            );
        } else {
            assert!(
                matches!(open, Err(Error::UnsupportedKeyFormat { .. })),
                "a non-identity key format is not itself resolvable: {open:?}"
            );
        }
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

#[test]
fn session_key_iv_and_cenc_keyid_are_written_in_uppercase_hex() {
    let master = broadcast_hls::MasterPlaylist::parse(
        "#EXTM3U\n\
         #EXT-X-SESSION-KEY:METHOD=AES-128,URI=\"k\",IV=0x0A0000000000000000000000000000FF\n\
         #EXT-X-STREAM-INF:BANDWIDTH=1\nv.m3u8\n",
        &crate::support::limits(),
    )
    .unwrap();
    let rendered = master.to_m3u8().unwrap();
    assert!(
        rendered.contains("IV=0x0A0000000000000000000000000000FF"),
        "{rendered}"
    );
    let mixed = broadcast_hls::cenc_ext_x_key(
        broadcast_core::cenc::CencScheme::Cbcs,
        &TEST_KID_MIXED,
        "https://k",
    )
    .unwrap()
    .unwrap();
    assert!(
        mixed.ends_with("KEYID=0x0123456789ABCDEF0123456789ABCDEF"),
        "{mixed}"
    );
}

const TEST_KID_MIXED: [u8; 16] = [
    0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef,
];
