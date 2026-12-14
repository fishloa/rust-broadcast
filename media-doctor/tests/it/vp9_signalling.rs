//! `vpcC` versus VP9 bitstream signalling: the clean fixture has no finding,
//! an edited bit depth produces one.

use media_doctor::check_container_codec;

fn report(bytes: &[u8]) -> Vec<String> {
    let mut out = media_doctor::Report::with_cap(10_000);
    check_container_codec(bytes, &mut out, test_harness::isobmff_limits());
    out.findings()
        .iter()
        .filter(|finding| finding.rule_id.as_str() == "vpcc-bitstream-mismatch")
        .map(|finding| format!("{finding:?}"))
        .collect()
}

#[test]
fn vp9_vpcc_signalling_matches_the_bitstream() {
    let bytes = test_fixtures::read("mp4/cenc-interop/src-vp9-superframe.mp4");
    assert!(
        report(&bytes).is_empty(),
        "clean VP9 fixture must have no finding"
    );
}

#[test]
fn an_edited_vpcc_bit_depth_is_reported() {
    let mut bytes = test_fixtures::read("mp4/cenc-interop/src-vp9-superframe.mp4").to_vec();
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
