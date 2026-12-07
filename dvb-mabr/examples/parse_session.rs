//! Parse a DVB-MABR gateway configuration XML file and print its sessions.
//!
//! Usage: cargo run -p dvb-mabr --example parse_session -- <config.xml>

use broadcast_common::bounded::{Limit, read_file_bounded_string};
use broadcast_common::xml_chars::XmlLimits;
use dvb_mabr::MulticastGatewayConfiguration;
use std::env;
use std::path::Path;
use std::process;

const MAX_CONFIG_BYTES: usize = 4 << 20;

const CONFIG_LIMIT: Limit = Limit::new("MABR configuration", MAX_CONFIG_BYTES as u64);

const XML_LIMITS: XmlLimits = XmlLimits::for_profile(broadcast_core::Profile::Headend)
    .with_max_bytes(MAX_CONFIG_BYTES)
    .with_max_depth(32)
    .with_max_elements(100_000)
    .with_max_attribute_bytes(8 * 1024)
    .with_max_attributes(256);

fn main() {
    let path = match env::args().nth(1) {
        Some(p) => p,
        None => {
            eprintln!("Usage: parse_session <config.xml>");
            process::exit(1);
        }
    };

    let xml = read_file_bounded_string(Path::new(&path), CONFIG_LIMIT).unwrap_or_else(|e| {
        eprintln!("cannot read {path}: {e}");
        process::exit(1);
    });

    let config = MulticastGatewayConfiguration::parse_str(&xml, XML_LIMITS).unwrap_or_else(|e| {
        eprintln!("parse error: {e}");
        process::exit(1);
    });

    println!("Schema version: {}", config.schema_version);
    println!("Sessions: {}", config.sessions.len());

    for (i, session) in config.sessions.iter().enumerate() {
        println!("\n  Session [{i}]:");
        println!("    Service ID: {}", session.service_identifier);
        println!("    Manifests:  {}", session.manifest_locators.len());
        println!("    Transports: {}", session.transport_sessions.len());
    }
}
