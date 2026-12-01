//! `FourCc`: the wire tokens of MS-SSTR §2.2.2.5 and the real manifests'
//! spellings.

use broadcast_smooth::{FourCc, SmoothManifest};

const ALL: [FourCc; 10] = [
    FourCc::H264,
    FourCc::Avc1,
    FourCc::Aacl,
    FourCc::Aach,
    FourCc::Stpp,
    FourCc::Wvtt,
    FourCc::H265,
    FourCc::Hevc,
    FourCc::Hvc1,
    FourCc::Hev1,
];

#[test]
fn every_name_parses_back_to_its_variant() {
    for four_cc in ALL {
        assert_eq!(FourCc::parse(four_cc.name()), Some(four_cc));
        assert_eq!(four_cc.to_string(), four_cc.name());
        assert!(four_cc.matches(four_cc.name()));
    }
}

#[test]
fn the_wire_tokens_are_the_spec_spellings() {
    let names: Vec<&str> = ALL.iter().map(FourCc::name).collect();
    assert_eq!(
        names,
        [
            "H264", "AVC1", "AACL", "AACH", "stpp", "wvtt", "H265", "HEVC", "HVC1", "HEV1"
        ]
    );
}

#[test]
fn matching_ignores_case_and_rejects_other_codes() {
    assert_eq!(FourCc::parse("h264"), Some(FourCc::H264));
    assert_eq!(FourCc::parse("STPP"), Some(FourCc::Stpp));
    assert!(FourCc::Aacl.matches("aacl"));
    assert!(!FourCc::Aacl.matches("AACH"));
    assert_eq!(FourCc::parse("WVC1"), None);
    assert_eq!(FourCc::parse(""), None);
}

#[test]
fn aliases_share_a_canonical_codec() {
    assert_eq!(FourCc::Avc1.canonical(), FourCc::H264);
    for hevc in [FourCc::Hevc, FourCc::Hvc1, FourCc::Hev1, FourCc::H265] {
        assert_eq!(hevc.canonical(), FourCc::H265);
    }
    assert_eq!(FourCc::Aach.canonical(), FourCc::Aach);
}

#[test]
fn every_real_manifest_quality_names_a_recognised_four_cc() {
    let mut seen = 0usize;
    for (name, xml) in crate::round_trip_real::manifests() {
        let manifest = SmoothManifest::parse(&xml, crate::test_limits()).expect("parse");
        for quality in manifest.streams.iter().flat_map(|s| &s.qualities) {
            assert!(
                FourCc::parse(&quality.four_cc).is_some(),
                "{name}: unrecognised FourCC {}",
                quality.four_cc
            );
            seen += 1;
        }
    }
    assert!(seen > 0);
}
