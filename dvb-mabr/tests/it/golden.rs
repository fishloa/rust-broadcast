//! Byte-for-byte golden gate: the parse result (as a `Debug` dump) and the
//! serialized XML of every committed fixture must equal the files in
//! `fixtures/golden/mabr/`, which were generated from the pre-quick-xml code on
//! `origin/main` (see `fixtures/golden/mabr/PROVENANCE.md`). Set `GOLDEN_BLESS=<dir>` to
//! write the files instead of comparing.
#![cfg(feature = "std")]

use std::fs;
use std::path::Path;

use dvb_mabr::{MulticastGatewayConfiguration, MulticastServerConfiguration};

fn check(name: &str, actual: &str) {
    if let Ok(dir) = std::env::var("GOLDEN_BLESS") {
        assert!(
            std::env::var_os("CI").is_none(),
            "refuse to re-bless a golden under CI=true (GOLDEN_BLESS is a local review step)"
        );
        let path = Path::new(&dir).join(name);
        fs::create_dir_all(&dir).expect("create golden dir");
        fs::write(&path, actual).expect("write golden");
        return;
    }
    let path = test_fixtures::path(&format!("golden/mabr/{}", name));
    let expected = fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {path:?}: {e}"));
    assert_eq!(actual, expected, "{name} differs from the golden output");
}

fn fixture(name: &str) -> String {
    test_fixtures::read_to_string(&format!("mabr/{name}"))
}

#[test]
fn server_fixture_matches_golden() {
    let parsed = MulticastServerConfiguration::parse_str(
        &fixture("annex-c1-server-config.xml"),
        crate::test_limits(),
    )
    .expect("parse");
    check("annex-c1.parse.txt", &format!("{parsed:#?}\n"));
    check("annex-c1.xml", &parsed.to_xml().expect("render"));
}

#[test]
fn gateway_fixtures_match_golden() {
    for (file, stem) in [
        ("annex-c2-gateway-bootstrap.xml", "annex-c2"),
        ("annex-c3-gateway-config.xml", "annex-c3"),
    ] {
        let parsed = MulticastGatewayConfiguration::parse_str(&fixture(file), crate::test_limits())
            .expect("parse");
        check(&format!("{stem}.parse.txt"), &format!("{parsed:#?}\n"));
        check(&format!("{stem}.xml"), &parsed.to_xml().expect("render"));
    }
}

/// Specials in attributes and text: `& < > " '` escaped exactly as before.
#[test]
fn specials_document_matches_golden() {
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<MulticastGatewayConfiguration schemaVersion="2" xmlns="urn:dvb:metadata:MulticastSessionConfiguration:2024">
  <MulticastSession serviceIdentifier="a&amp;b&lt;c&gt;d&quot;e&apos;f">
    <PresentationManifestLocator manifestId="m1" contentType="application/dash+xml">https://x/?a=1&amp;b=&lt;2&gt; &quot;q&quot; 'z'</PresentationManifestLocator>
  </MulticastSession>
</MulticastGatewayConfiguration>"#;
    let parsed =
        MulticastGatewayConfiguration::parse_str(xml, crate::test_limits()).expect("parse");
    check("specials.parse.txt", &format!("{parsed:#?}\n"));
    check("specials.xml", &parsed.to_xml().expect("render"));
}

/// Re-blessing is a local review step: under `CI=true` the switch must fail the
/// run (this re-runs this binary with both set, and on the old code it would
/// have written the golden and exited green).
#[test]
fn a_bless_is_refused_under_ci() {
    let dir = std::env::temp_dir().join(format!("mabr-bless-refused-{}", std::process::id()));
    let out = std::process::Command::new(std::env::current_exe().expect("test binary"))
        .args([
            "golden::server_fixture_matches_golden",
            "--exact",
            "--nocapture",
        ])
        .env("GOLDEN_BLESS", &dir)
        .env("CI", "true")
        .output()
        .expect("run the test binary");
    let _ = fs::remove_dir_all(&dir);
    assert!(!dir.exists(), "a refused bless must write no golden");
    assert!(
        !out.status.success(),
        "GOLDEN_BLESS under CI must fail instead of re-blessing"
    );
}
