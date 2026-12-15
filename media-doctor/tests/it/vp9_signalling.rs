//! `vpcC` versus VP9 bitstream signalling: the clean fixture has no finding,
//! an edited bit depth produces one.

use media_doctor::check_container_codec;

fn report(bytes: &[u8]) -> Vec<String> {
    let mut out = media_doctor::Report::with_cap(10_000);
    check_container_codec(
        bytes,
        &mut out,
        test_harness::isobmff_limits(),
        &test_harness::limits::vp9(),
    );
    out.findings()
        .iter()
        .filter(|finding| finding.rule_id.as_str() == "vpcc-bitstream-mismatch")
        .map(|finding| format!("{finding:?}"))
        .collect()
}

#[test]
fn vp9_vpcc_signalling_matches_the_bitstream() {
    let bytes = test_fixtures::read("mp4/cenc-interop/src-vp9.mp4");
    assert!(
        report(&bytes).is_empty(),
        "clean VP9 fixture must have no finding"
    );
}

#[test]
fn an_edited_vpcc_bit_depth_is_reported() {
    let mut bytes = test_fixtures::read("mp4/cenc-interop/src-vp9.mp4").to_vec();
    let at = bytes
        .windows(4)
        .position(|window| window == b"vpcC")
        .expect("vpcC box");
    let bit_depth_at = at + 4 + 4 + 2;
    assert_eq!(bytes[bit_depth_at] & 0xf0, 0x80, "fixture is 8-bit");
    bytes[bit_depth_at] = (bytes[bit_depth_at] & 0x0f) | 0xa0;
    let findings = report(&bytes);
    assert!(!findings.is_empty(), "edited vpcC must produce a finding");
    assert!(
        findings[0].contains("vpcc-bitstream-mismatch"),
        "{:?}",
        findings[0]
    );
}

fn vpcc_offset(bytes: &[u8]) -> usize {
    bytes
        .windows(4)
        .position(|window| window == b"vpcC")
        .expect("vpcC box")
        + 4
        + 4
        + 2
}

fn set_chroma(bytes: &mut [u8], chroma: u8) {
    let at = vpcc_offset(bytes);
    bytes[at] = (bytes[at] & 0xf1) | ((chroma & 0b111) << 1);
}

fn set_range(bytes: &mut [u8], full: bool) {
    let at = vpcc_offset(bytes);
    bytes[at] = (bytes[at] & 0xfe) | u8::from(full);
}

#[test]
fn a_vpcc_422_against_a_420_stream_is_reported() {
    let mut bytes = test_fixtures::read("mp4/cenc-interop/src-vp9.mp4").to_vec();
    set_chroma(&mut bytes, 2);
    let findings = report(&bytes);
    assert!(
        findings
            .iter()
            .any(|line| line.contains("chromaSubsampling 2")),
        "{findings:?}"
    );
}

#[test]
fn a_vpcc_full_range_against_a_limited_stream_is_reported() {
    let mut bytes = test_fixtures::read("mp4/cenc-interop/src-vp9.mp4").to_vec();
    set_range(&mut bytes, true);
    let findings = report(&bytes);
    assert!(
        findings
            .iter()
            .any(|line| line.contains("videoFullRangeFlag 1")),
        "{findings:?}"
    );
}

#[test]
fn vpcc_chroma_zero_means_420_and_is_conformant() {
    let mut bytes = test_fixtures::read("mp4/cenc-interop/src-vp9.mp4").to_vec();
    set_chroma(&mut bytes, 0);
    assert!(
        report(&bytes).is_empty(),
        "chromaSubsampling 0 is 4:2:0 vertical"
    );
}

#[test]
fn svc_layers_produce_one_dimension_finding() {
    let Some(path) = test_fixtures::private("video/vp9/cenc/src-vp9-svc.mp4") else {
        eprintln!("SKIPPED: private VP9 fixtures are not checked out");
        return;
    };
    let bytes = std::fs::read(path).expect("read SVC clip");
    let findings = report(&bytes);
    let dimensions: Vec<_> = findings
        .iter()
        .filter(|line| line.contains("exceeds the sample entry"))
        .collect();
    assert_eq!(dimensions.len(), 1, "{findings:?}");
}
