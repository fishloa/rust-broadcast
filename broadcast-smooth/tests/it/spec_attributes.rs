//! Every attribute MS-SSTR §2.2.2 lists for `SmoothStreamingMedia`,
//! `Protection`/`ProtectionHeader`, `StreamIndex`, `QualityLevel` and `c` is
//! carried through a parse and a write, vendor extensions included.

use std::collections::BTreeSet;

use broadcast_smooth::SmoothManifest;

const SYSTEM_ID: &str = "{9A04F079-9840-4286-AB92-E65BE0885F95}";
const SECOND_SYSTEM_ID: &str = "{EDEF8BA9-79D6-4ACE-A3C8-27DCD51D21ED}";

fn manifest() -> String {
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<SmoothStreamingMedia MajorVersion="2" MinorVersion="2" TimeScale="10000000" Duration="600000000" IsLive="TRUE" LookAheadFragmentCount="3" DVRWindowLength="1200000000" VendorRoot="r">
<Protection><ProtectionHeader SystemID="{SYSTEM_ID}">QUJD</ProtectionHeader><ProtectionHeader SystemID="{SECOND_SYSTEM_ID}">REVG</ProtectionHeader></Protection>
<StreamIndex Type="video" Subtype="" Name="video" TimeScale="10000000" Chunks="2" QualityLevels="1" Url="QualityLevels({{bitrate}})/Fragments(video={{start time}})" MaxWidth="1280" MaxHeight="720" DisplayWidth="1280" DisplayHeight="720" ParentStreamIndex="main" ManifestOutput="FALSE" VendorStream="s">
<QualityLevel Index="0" Bitrate="2000000" FourCC="H264" MaxWidth="1280" MaxHeight="720" CodecPrivateData="0001" NALUnitLengthField="4" VendorLevel="q" />
<c n="0" t="0" d="20000000" r="2" />
</StreamIndex>
<StreamIndex Type="audio" Name="audio" Chunks="2" QualityLevels="1" Url="QualityLevels({{bitrate}})/Fragments(audio={{start time}})">
<QualityLevel Index="0" Bitrate="128000" FourCC="AACL" SamplingRate="48000" Channels="2" BitsPerSample="16" PacketSize="4" AudioTag="255" CodecPrivateData="1190" />
<c d="20000000" r="2" />
</StreamIndex>
</SmoothStreamingMedia>"#
    )
}

fn names(xml: &str) -> BTreeSet<(String, String)> {
    let mut out = BTreeSet::new();
    for tag in xml.split('<').skip(1) {
        let Some(tag) = tag.split('>').next() else {
            continue;
        };
        let mut parts = tag.split_whitespace();
        let Some(element) = parts.next() else {
            continue;
        };
        if element.starts_with(['/', '?']) {
            continue;
        }
        let mut rest = tag[element.len()..].trim_start();
        while let Some(eq) = rest.find('=') {
            let name = rest[..eq].trim();
            let after = &rest[eq + 1..];
            let quote = after.chars().next().expect("quote");
            let end = after[1..].find(quote).expect("closing quote");
            out.insert((element.to_string(), name.to_string()));
            rest = after[end + 2..].trim_start();
        }
    }
    out
}

#[test]
fn no_attribute_of_the_standard_is_dropped_on_writing() {
    let source = manifest();
    let model = SmoothManifest::parse(&source, crate::test_limits()).expect("parse");
    let rendered = model.to_xml().expect("write");
    let dropped: Vec<_> = names(&source)
        .difference(&names(&rendered))
        .cloned()
        .collect();
    assert!(dropped.is_empty(), "dropped on writing: {dropped:?}");
    let again = SmoothManifest::parse(&rendered, crate::test_limits()).expect("reparse");
    assert_eq!(again, model);
}

#[test]
fn the_specification_name_of_the_look_ahead_attribute_is_read() {
    let xml = r#"<SmoothStreamingMedia MajorVersion="2" MinorVersion="0" IsLive="TRUE" LookaheadCount="4"/>"#;
    let model = SmoothManifest::parse(xml, crate::test_limits()).expect("parse");
    assert_eq!(model.look_ahead_fragment_count, Some(4));
}

#[test]
fn every_real_manifest_keeps_its_attributes() {
    for (name, xml) in crate::round_trip_real::manifests() {
        let model = SmoothManifest::parse(&xml, crate::test_limits()).expect("parse");
        let rendered = model.to_xml().expect("write");
        let dropped: Vec<_> = names(&xml).difference(&names(&rendered)).cloned().collect();
        assert!(
            dropped.is_empty(),
            "{name}: dropped on writing: {dropped:?}"
        );
    }
}
