//! G2 — round trip on real data. Every committed Smooth client Manifest
//! (`fixtures/smooth/**`, ffmpeg's own `smoothstreaming` muxer output, and
//! `fixtures/golden/smooth/*.xml`, recorded from `transmux`'s writer in PR
//! #2360) is parsed, serialized, and re-parsed: the second model must equal
//! the first, and serializing it again must give the identical string (the
//! serializer is a fixed point).
//!
//! Fixtures are resolved through `test_fixtures` at run time — a missing
//! fixture is a hard failure, never a silent skip.

use broadcast_core::timescale::Timescale;
use broadcast_smooth::SmoothManifest;

fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
    let entries = std::fs::read_dir(dir).unwrap_or_else(|e| panic!("read {}: {e}", dir.display()));
    for entry in entries {
        let path = entry.expect("dir entry").path();
        if path.is_dir() {
            walk(&path, out);
        } else {
            out.push(path);
        }
    }
}

pub(crate) fn manifests() -> Vec<(String, String)> {
    let mut paths = Vec::new();
    for dir in ["smooth", "golden/smooth"] {
        walk(&test_fixtures::root().join(dir), &mut paths);
    }
    paths.sort();
    let mut out = Vec::new();
    for path in paths {
        let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if file_name.starts_with("wrm-") {
            continue;
        }
        let is_manifest = path.file_name().is_some_and(|n| n == "Manifest")
            || path.extension().is_some_and(|e| e == "xml");
        if is_manifest {
            let name = path
                .strip_prefix(test_fixtures::root())
                .expect("under fixtures root")
                .display()
                .to_string();
            let xml = std::fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
            out.push((name, xml));
        }
    }
    assert!(
        out.iter().any(|(n, _)| n.starts_with("smooth/")),
        "no ffmpeg Smooth manifest found under fixtures/smooth"
    );
    out
}

#[test]
fn every_real_manifest_reparses_equal_and_serializes_to_a_fixed_point() {
    let mut checked = 0usize;
    for (name, xml) in manifests() {
        let first = SmoothManifest::parse(&xml, crate::test_limits())
            .unwrap_or_else(|e| panic!("{name}: parse failed: {e}"));
        checked += 1;
        let rendered = first
            .to_xml()
            .unwrap_or_else(|e| panic!("{name}: render failed: {e}"));
        let second = SmoothManifest::parse(&rendered, crate::test_limits())
            .unwrap_or_else(|e| panic!("{name}: re-parse failed: {e}\n{rendered}"));
        assert_eq!(second, first, "{name}: re-parsed model differs");
        assert_eq!(
            second
                .to_xml()
                .unwrap_or_else(|e| panic!("{name}: render failed: {e}")),
            rendered,
            "{name}: serialization is not a fixed point"
        );
        println!(
            "{name}: {} stream(s), round-trip equal and a fixed point",
            first.streams.len()
        );
    }
    assert!(checked > 0, "no manifest was checked");
}

#[test]
fn mutating_a_parsed_manifest_changes_the_output() {
    for (name, xml) in manifests() {
        let Ok(mut model) = SmoothManifest::parse(&xml, crate::test_limits()) else {
            continue;
        };
        let before = model.to_xml().expect("renders");
        model.timescale = Timescale::try_new(model.timescale.get().saturating_add(1))
            .expect("a bumped timescale stays non-zero");
        let after = model.to_xml().expect("renders");
        assert_ne!(before, after, "{name}: a mutated TimeScale changed nothing");
    }
}

const CUSTOM_ATTRIBUTES_MANIFEST: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<SmoothStreamingMedia MajorVersion="2" MinorVersion="0" Duration="30000000" TimeScale="10000000">
  <StreamIndex Type="video" Chunks="1" QualityLevels="2" MaxWidth="720" MaxHeight="480" Url="QualityLevels({bitrate},{CustomAttributes})/Fragments(video={start time})" Name="video">
    <QualityLevel Index="0" Bitrate="307200" FourCC="WVC1" MaxWidth="720" MaxHeight="480">
      <CustomAttributes>
        <Attribute Name="Compatibility" Value="Desktop"/>
      </CustomAttributes>
    </QualityLevel>
    <QualityLevel Index="1" Bitrate="307200" FourCC="WVC1" MaxWidth="720" MaxHeight="480">
      <CustomAttributes>
        <Attribute Name="Compatibility" Value="Handheld"/>
        <Attribute Name="Tier" Value="b"/>
      </CustomAttributes>
    </QualityLevel>
    <c t="0" d="30000000"/>
  </StreamIndex>
</SmoothStreamingMedia>"#;

#[test]
fn custom_attributes_parse_serialize_and_tell_two_levels_of_one_bitrate_apart() {
    let manifest =
        broadcast_smooth::SmoothManifest::parse(CUSTOM_ATTRIBUTES_MANIFEST, crate::test_limits())
            .expect("parses");
    let stream = &manifest.streams[0];
    assert_eq!(stream.qualities[0].custom_attributes.len(), 1);
    assert_eq!(stream.qualities[1].custom_attributes.len(), 2);
    let urls: Vec<String> = stream
        .qualities
        .iter()
        .map(|quality| stream.resolve_fragment_url(quality, 0))
        .collect();
    assert_eq!(
        urls,
        [
            "QualityLevels(307200,Compatibility=Desktop)/Fragments(video=0)",
            "QualityLevels(307200,Compatibility=Handheld,Tier=b)/Fragments(video=0)",
        ]
    );
    let xml = manifest.to_xml().expect("renders");
    let again =
        broadcast_smooth::SmoothManifest::parse(&xml, crate::test_limits()).expect("re-parses");
    assert_eq!(again, manifest);
    assert_eq!(again.to_xml().expect("renders"), xml);
}
