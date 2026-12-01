//! Structural round-trip test: `parse_str -> to_xml -> parse_str` must yield
//! an equal document for all three committed fixtures (see
//! `fixtures/PROVENANCE.md`). Byte-identical XML is explicitly NOT required
//! for a text/markup format (attribute order, whitespace, and empty-element
//! spelling are not preserved) — see the crate-root doc comment.
#![cfg(feature = "std")]

use std::fs;
use std::path::PathBuf;

use dvb_mabr::{MulticastGatewayConfiguration, MulticastServerConfiguration};

fn fixture_path(name: &str) -> PathBuf {
    test_fixtures::path(&format!("mabr/{name}"))
}

fn read_fixture(name: &str) -> String {
    let path = fixture_path(name);
    fs::read_to_string(&path).unwrap_or_else(|e| panic!("failed to read fixture {path:?}: {e}"))
}

#[test]
fn server_config_round_trips() {
    let xml = read_fixture("annex-c1-server-config.xml");
    let parsed = MulticastServerConfiguration::parse_str(&xml, crate::test_limits())
        .expect("parse fixture 1");

    // Sanity: the fixture actually exercises the model, so a stubbed-out
    // parser (e.g. one that returns empty Vecs) would fail these asserts.
    assert_eq!(parsed.schema_version, 2);
    assert_eq!(parsed.gateway_config_transport_sessions.len(), 2);
    assert_eq!(parsed.sessions.len(), 2);
    assert_eq!(parsed.macros.len(), 1);
    assert_eq!(parsed.macros[0].key, "PrimaryCDN");
    assert_eq!(parsed.sessions[0].transport_sessions.len(), 3);
    assert_eq!(parsed.sessions[1].transport_sessions.len(), 2);
    assert!(
        !parsed.sessions[0].transport_sessions[0]
            .fec_params
            .is_empty()
    );
    assert!(
        parsed.sessions[0].transport_sessions[0]
            .unicast_repair
            .is_some()
    );
    assert!(
        parsed.sessions[0].transport_sessions[0]
            .object_carousel
            .is_some()
    );
    assert!(parsed.reporting.is_some());

    let xml2 = parsed.to_xml().expect("render");
    let reparsed = MulticastServerConfiguration::parse_str(&xml2, crate::test_limits())
        .expect("parse serialized fixture 1");
    assert_eq!(parsed, reparsed, "round-trip changed the parsed document");

    // Mutation-bites: changing a field must change the serialized output
    // (kills a raw-passthrough/echo serializer).
    let mut mutated = parsed.clone();
    mutated.schema_version = 99;
    assert_ne!(mutated.to_xml().expect("render"), xml2);
}

#[test]
fn gateway_bootstrap_round_trips() {
    let xml = read_fixture("annex-c2-gateway-bootstrap.xml");
    let parsed = MulticastGatewayConfiguration::parse_str(&xml, crate::test_limits())
        .expect("parse fixture 2");

    assert_eq!(parsed.schema_version, 2);
    assert_eq!(parsed.gateway_config_transport_sessions.len(), 2);
    assert!(
        parsed.sessions.is_empty(),
        "bootstrap document carries no MulticastSession"
    );
    let ts = &parsed.gateway_config_transport_sessions[0];
    assert!(ts.session_idle_timeout.is_none());
    assert!(!ts.fec_params.is_empty());
    assert!(ts.object_carousel.is_some());

    let xml2 = parsed.to_xml().expect("render");
    let reparsed = MulticastGatewayConfiguration::parse_str(&xml2, crate::test_limits())
        .expect("parse serialized fixture 2");
    assert_eq!(parsed, reparsed, "round-trip changed the parsed document");

    let mut mutated = parsed.clone();
    mutated.gateway_config_transport_sessions[0]
        .bit_rate
        .maximum += 1;
    assert_ne!(mutated.to_xml().expect("render"), xml2);
}

#[test]
fn full_gateway_config_round_trips() {
    let xml = read_fixture("annex-c3-gateway-config.xml");
    let parsed = MulticastGatewayConfiguration::parse_str(&xml, crate::test_limits())
        .expect("parse fixture 3");

    assert_eq!(parsed.sessions.len(), 2);
    assert!(parsed.valid_until.is_some());
    assert!(
        parsed.gateway_config_transport_sessions.is_empty(),
        "full gateway config has no gateway config transport sessions"
    );
    let alpha = &parsed.sessions[0];
    assert_eq!(alpha.manifest_locators.len(), 2);
    assert_eq!(
        alpha.manifest_locators[0].locator,
        "http://edge.cdn1.co.uk/simulcast/bbc-one/scotland/manifest.mpd"
    );
    assert!(
        alpha.manifest_locators[0]
            .content_playback_path_pattern
            .is_some()
    );
    assert_eq!(alpha.transport_sessions.len(), 3);
    assert!(parsed.reporting.is_some());

    let xml2 = parsed.to_xml().expect("render");
    let reparsed = MulticastGatewayConfiguration::parse_str(&xml2, crate::test_limits())
        .expect("parse serialized fixture 3");
    assert_eq!(parsed, reparsed, "round-trip changed the parsed document");

    let mut mutated = parsed.clone();
    mutated.sessions[0].service_identifier = "urn:example:service:mutated".into();
    assert_ne!(mutated.to_xml().expect("render"), xml2);
}
