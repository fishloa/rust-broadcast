//! Parse the committed multicast server configuration, list each service with
//! its multicast endpoints, and check the document survives a serialise and
//! parse round trip.
//!
//! Run with: `cargo run -p dvb-mabr --example server_config`

use broadcast_common::bounded::{Limit, read_file_bounded_string};
use broadcast_common::xml_chars::XmlLimits;
use dvb_mabr::MulticastServerConfiguration;

const MAX_CONFIG_BYTES: usize = 4 << 20;
const CONFIG_LIMIT: Limit = Limit::new("MABR server configuration", MAX_CONFIG_BYTES as u64);
const XML_LIMITS: XmlLimits = XmlLimits::for_profile(broadcast_core::Profile::Headend)
    .with_max_bytes(MAX_CONFIG_BYTES)
    .with_max_depth(32)
    .with_max_elements(100_000)
    .with_max_attribute_bytes(8 * 1024)
    .with_max_attributes(256);

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = test_fixtures::path("mabr/annex-c1-server-config.xml");
    let xml = read_file_bounded_string(&path, CONFIG_LIMIT)?;
    let config = MulticastServerConfiguration::parse_str(&xml, XML_LIMITS)?;

    println!("schema version {}", config.schema_version);
    for session in &config.sessions {
        println!("service {}", session.service_identifier);
        for transport in &session.transport_sessions {
            for endpoint in &transport.endpoints {
                println!("  {} -> {}:{}", transport.id, endpoint.group, endpoint.port);
            }
        }
    }

    let again = MulticastServerConfiguration::parse_str(&config.to_xml()?, XML_LIMITS)?;
    assert_eq!(again, config);
    println!("round trip equal");
    Ok(())
}
