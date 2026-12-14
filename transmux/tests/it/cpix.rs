//! CPIX → CENC conversion: usage-rule selection and an external decryption
//! oracle over `fixtures/mp4/cenc-interop/src-avc.mp4`.
//!
//! Expected key ids and key values come from the published DASH-IF CPIX test
//! vectors' `Readme.md` and `Complex.xml` rule text, reached only through
//! `test-fixtures::private`.

#![cfg(feature = "cpix")]

use broadcast_core::cenc::CencScheme;
use broadcast_cpix::{Limits, Profile, parse_str};
use std::process::Command;
use test_fixtures::process::{output_bounded, require_tool, require_tool_lenient, tool};
use test_harness::collect::{CollectMode, media_from_mp4};
use transmux::cenc_segment::protect_init_segment;
use transmux::cpix::{TrackFacts, key_map, plan, plan_from_keys, plan_with_mac_key};
use transmux::{CencEncryptStage, EncryptConfig, Error, IvGen, SubsamplePolicy};

const VIDEO_KEY: &str = "a466cdfd-e556-4b1d-8098-c1a4aa78997a";
const AUDIO_KEY: &str = "b4c3188b-eddd-453d-9bc2-1cbca7566239";
const ORACLE_KID: &str = "bd5adf51-cf04-410f-aac3-ec63a69e929e";
const ORACLE_KEY_B64: &str = "3rWoHYasQubO6HbJGrGtLw==";
const TOOL_DEADLINE: std::time::Duration = std::time::Duration::from_secs(60);

fn limits() -> Limits {
    Limits::for_profile(Profile::Server)
        .with_max_keys(256)
        .with_max_rules(512)
        .with_max_drm_systems(256)
        .with_max_signatures(256)
}

fn complex() -> broadcast_cpix::CpixDocument {
    let path = test_fixtures::private("cpix/test-vectors/Complex.xml")
        .unwrap_or_else(|| panic!("private CPIX vector Complex.xml must be present"));
    let bytes = std::fs::read(&path).expect("read Complex.xml");
    broadcast_cpix::parse(&bytes, &limits()).expect("parse Complex.xml")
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

#[test]
fn complex_usage_rules_select_video_at_both_bitrates_and_audio() {
    let doc = complex();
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
        let result = plan_from_keys(&doc, &keys, &[facts]).expect("video selection");
        assert_eq!(
            result.tracks[0].kid,
            *expected_video.as_bytes(),
            "Complex.xml VideoFilter: [1000, 2073600] HDR or [1000, 16777216] SDR, BitrateFilter 1k..5M or 10M..32M"
        );
        assert_eq!(result.tracks[0].scheme, CencScheme::Cenc);
    }
    for (channels, bitrate) in [(2, 2_000_000), (8, 20_000_000)] {
        let facts = TrackFacts::new(false)
            .with_channels(channels)
            .with_bitrate(bitrate)
            .with_labels(vec!["EncryptedStream".into()]);
        let result = plan_from_keys(&doc, &keys, &[facts]).expect("audio selection");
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
    let doc = complex();
    let keys = fake_keys(&doc);
    let facts = TrackFacts::new(false)
        .with_channels(2)
        .with_bitrate(2_000_000)
        .with_labels(vec!["EncryptedStream".into()]);
    let result = plan_from_keys(&doc, &keys, &[facts]).unwrap();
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
fn unusable_and_ambiguous_rules_are_typed_errors() {
    let doc = r#"<CPIX xmlns="urn:dashif:org:cpix" xmlns:pskc="urn:ietf:params:xml:ns:keyprov:pskc">
      <ContentKeyList>
        <ContentKey kid="bd5adf51-cf04-410f-aac3-ec63a69e929e"><Data><pskc:Secret><pskc:PlainValue>3rWoHYasQubO6HbJGrGtLw==</pskc:PlainValue></pskc:Secret></Data></ContentKey>
        <ContentKey kid="d2920429-87ab-41e6-a4c5-a8c836b6312e"><Data><pskc:Secret><pskc:PlainValue>3rWoHYasQubO6HbJGrGtLw==</pskc:PlainValue></pskc:Secret></Data></ContentKey>
      </ContentKeyList>
      <ContentKeyUsageRuleList>
        <ContentKeyUsageRule kid="bd5adf51-cf04-410f-aac3-ec63a69e929e" intendedTrackType="UHD">
          <BitrateFilter minBitrate="1000" maxBitrate="5000000"/>
        </ContentKeyUsageRule>
        <ContentKeyUsageRule kid="d2920429-87ab-41e6-a4c5-a8c836b6312e" intendedTrackType="AUDIO">
          <BitrateFilter minBitrate="1000" maxBitrate="5000000"/>
        </ContentKeyUsageRule>
      </ContentKeyUsageRuleList>
    </CPIX>"#;
    let document = parse_str(doc, &limits()).unwrap();
    let keys = fake_keys(&document);
    let facts = TrackFacts::new(false).with_bitrate(2_000_000);
    assert!(matches!(
        plan_from_keys(&document, &keys, &[facts]),
        Err(Error::CpixAmbiguousKey)
    ));
    let facts = TrackFacts::new(false).with_bitrate(40_000_000);
    assert!(matches!(
        plan_from_keys(&document, &keys, &[facts]),
        Err(Error::CpixNoKeyForTrack { track: 0, .. })
    ));
    let facts = TrackFacts::new(false);
    assert!(matches!(
        plan_from_keys(&document, &keys, &[facts]),
        Err(Error::CpixNoKeyForTrack { track: 0, .. })
    ));
}

#[test]
fn encrypted_document_without_real_mac_key_is_a_typed_error() {
    let path = test_fixtures::private("cpix/test-vectors/EncryptedContentKeys.xml")
        .expect("EncryptedContentKeys.xml must be present");
    let bytes = std::fs::read(path).expect("read EncryptedContentKeys.xml");
    let document = broadcast_cpix::parse(&bytes, &limits()).expect("parse encrypted CPIX");
    assert!(!document.delivery_data().is_empty());
    assert!(document.content_keys().iter().any(|key| matches!(
        key.data.secret,
        Some(broadcast_cpix::model::SecretValue::Encrypted { .. })
    )));
    let facts = [TrackFacts::new(false).with_channels(2)];
    assert!(matches!(
        plan(&document, 0, &[0; 32], &facts),
        Err(Error::CpixEncryptedKeysNeedMacKey)
    ));
    // The caller-supplied real keys path is distinct: a wrong MAC key fails
    // with a typed crypto error, never with a fabricated key.
    assert!(matches!(
        plan_with_mac_key(&document, 0, &[0; 32], Some(&[0; 64]), &facts),
        Err(Error::CpixDecryptionFailed { .. })
    ));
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
    let result = plan_from_keys(&document, &keys, &[facts]).expect("audio key");
    assert_eq!(kid_text(result.tracks[0].kid), ORACLE_KID);
}

#[test]
fn key_period_rules_are_refused_but_the_key_map_still_works() {
    let doc = r#"<CPIX xmlns="urn:dashif:org:cpix" xmlns:pskc="urn:ietf:params:xml:ns:keyprov:pskc">
      <ContentKeyList>
        <ContentKey kid="bd5adf51-cf04-410f-aac3-ec63a69e929e"><Data><pskc:Secret><pskc:PlainValue>3rWoHYasQubO6HbJGrGtLw==</pskc:PlainValue></pskc:Secret></Data></ContentKey>
      </ContentKeyList>
      <ContentKeyPeriodList><ContentKeyPeriod id="p1" index="1"/></ContentKeyPeriodList>
      <ContentKeyUsageRuleList>
        <ContentKeyUsageRule kid="bd5adf51-cf04-410f-aac3-ec63a69e929e">
          <KeyPeriodFilter periodId="p1"/>
        </ContentKeyUsageRule>
      </ContentKeyUsageRuleList>
    </CPIX>"#;
    let document = parse_str(doc, &limits()).unwrap();
    let keys = fake_keys(&document);
    let facts = TrackFacts::new(true);
    assert!(matches!(
        plan_from_keys(&document, &keys, &[facts]),
        Err(Error::CpixKeyRotationNotCarried)
    ));
    let map = key_map(&keys).unwrap();
    let expected = broadcast_cpix::KeyId::try_from(ORACLE_KID).unwrap();
    assert!(map.get(expected.as_bytes()).is_some());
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
    let cfg = EncryptConfig::new(scheme, kid, SubsamplePolicy::Video);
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

fn insert_pssh(mut init: Vec<u8>, pssh: &[u8]) -> Vec<u8> {
    let at = init
        .windows(8)
        .position(|window| &window[4..8] == b"moov")
        .expect("moov box");
    let moov_size = u32::from_be_bytes(init[at..at + 4].try_into().unwrap()) as usize;
    let end = at + moov_size;
    let total = moov_size + pssh.len();
    init[at..at + 4].copy_from_slice(&(total as u32).to_be_bytes());
    init.splice(end..end, pssh.iter().copied());
    init
}

/// The CPIX-selected key and its DRMSystem pssh survive a Bento4 and GPAC
/// round trip: both decrypt the protected clip to the committed clear AVC
/// samples. `REQUIRE_MP4BOX=1` makes a missing oracle a hard failure.
#[test]
fn cpix_selected_key_and_pssh_decrypt_with_bento4_and_gpac() {
    if std::env::var_os("REQUIRE_MP4BOX").is_none()
        && std::env::var_os(test_fixtures::process::REQUIRE_EXTERNAL_TOOLS).is_none()
    {
        eprintln!("skipping cpix external decryption oracle: set REQUIRE_MP4BOX=1 to run it");
        return;
    }
    let gp = require_tool("MP4Box", "-version", "REQUIRE_MP4BOX");
    let b4 = require_tool_lenient("mp4decrypt", "--version", "REQUIRE_MP4DECRYPT");
    if !(gp && b4) {
        return;
    }
    let complex = complex();
    let keys = fake_keys(&complex);
    let audio = TrackFacts::new(false)
        .with_channels(2)
        .with_bitrate(2_000_000)
        .with_labels(vec!["EncryptedStream".into()]);
    let selected = plan_from_keys(&complex, &keys, &[audio]).unwrap().tracks[0].clone();
    let pssh = selected.pssh[0].to_vec().unwrap();
    let scheme = selected.scheme;

    let key_bytes = broadcast_common::base64::base64_decode_strict(ORACLE_KEY_B64).unwrap();
    let inline = format!(
        r#"<CPIX xmlns="urn:dashif:org:cpix" xmlns:pskc="urn:ietf:params:xml:ns:keyprov:pskc">
          <ContentKeyList><ContentKey kid="{ORACLE_KID}"><Data><pskc:Secret><pskc:PlainValue>{ORACLE_KEY_B64}</pskc:PlainValue></pskc:Secret></Data></ContentKey></ContentKeyList>
          <DRMSystemList><DRMSystem systemId="edef8ba9-79d6-4ace-a3c8-27dcd51d21ed" kid="{ORACLE_KID}"><ContentProtectionData>{pssh_b64}</ContentProtectionData></DRMSystem></DRMSystemList>
          <ContentKeyUsageRuleList><ContentKeyUsageRule kid="{ORACLE_KID}"><BitrateFilter minBitrate="1000" maxBitrate="5000000"/></ContentKeyUsageRule></ContentKeyUsageRuleList>
        </CPIX>"#,
        pssh_b64 = broadcast_common::base64::base64_encode(&pssh)
    );
    let doc = parse_str(&inline, &limits()).unwrap();
    let keys = plan(
        &doc,
        0,
        &[0; 32],
        &[TrackFacts::new(false).with_bitrate(2_000_000)],
    )
    .expect("decrypted keys with no DeliveryData");
    let selected = &keys.tracks[0];
    assert_eq!(kid_text(selected.kid), ORACLE_KID);
    let key: [u8; 16] = key_bytes.try_into().unwrap();
    assert_eq!(selected.key, key);

    let path = test_fixtures::path("mp4/cenc-interop/src-avc.mp4");
    let clear_bytes = std::fs::read(&path).expect("read clear clip");
    let clear = media_from_mp4(clear_bytes.as_slice(), CollectMode::Seekable).expect("clear media");
    let expected = samples(&path);
    let protected = insert_pssh(encrypt(&clear, selected.key, selected.kid, scheme), &pssh);
    let dir = test_fixtures::process::scratch_dir("transmux_cpix");
    let input = dir.join("cpix-avc.mp4");
    std::fs::write(&input, &protected).unwrap();
    assert!(protected.windows(pssh.len()).any(|window| window == pssh));

    let out = dir.join("out.mp4");
    let _ = std::fs::remove_file(&out);
    run_tool(
        Command::new(tool("mp4decrypt"))
            .arg("--key")
            .arg(format!("{}:{}", ORACLE_KID.replace('-', ""), hex(&key)))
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
            hex(&key)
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
        &[0; 32],
        &[TrackFacts::new(false).with_channels(2)],
    )
    .unwrap();
    let selected = &keys.tracks[0];
    assert_eq!(selected.scheme, CencScheme::Cbcs);
    let iv: [u8; 16] = broadcast_common::base64::base64_decode_strict(IV_B64)
        .unwrap()
        .try_into()
        .unwrap();
    assert_eq!(selected.iv, Some(iv));
    let cfg = EncryptConfig::new(selected.scheme, selected.kid, SubsamplePolicy::WholeSample)
        .with_iv(IvGen::Constant(iv));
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
        &[0; 32],
        &[TrackFacts::new(false).with_channels(2)],
    )
    .unwrap();
    let selected = &keys.tracks[0];
    let cfg = EncryptConfig::new(selected.scheme, selected.kid, SubsamplePolicy::WholeSample)
        .with_iv(IvGen::Counter);
    let _stage = CencEncryptStage::new(selected.key, cfg).expect("CencEncryptStage::new");
}
