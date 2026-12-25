//! DVB multicast adaptive bitrate (ETSI TS 103 769 V1.2.1): the multicast
//! session configuration instance document of clause 10, parsed into typed
//! Rust structures and serialised back. A multicast server, a gateway and a
//! client-facing service are all coordinated by that one XML format; this crate
//! is for head-end and gateway software that produces or consumes it.
//!
//! The XML is read and written through `broadcast-common`'s bounded reader and
//! `quick-xml`, so every parse takes the caller's
//! `broadcast_common::xml_chars::XmlLimits`. It is a typed reader and writer,
//! not a schema validator: the round trip is equality of the parsed document
//! rather than byte identity, extension elements (Annex A.1) are skipped, and
//! presentation manifests (DASH, HLS) and the FLUTE/ROUTE transport are other
//! crates' concern (`broadcast-dash`, `broadcast-hls`, `rmt-flute`). Everything
//! except [`error`] needs `std`; a `no_std` build exposes only that module.
//!
//! # Quickstart
//!
//! ```rust
//! # #[cfg(feature = "std")]
//! # fn main() -> Result<(), dvb_mabr::Error> {
//! use broadcast_common::xml_chars::XmlLimits;
//! use dvb_mabr::MulticastGatewayConfiguration;
//!
//! let limits = || XmlLimits::for_profile(broadcast_core::Profile::Server)
//!     .with_max_bytes(4 << 20)
//!     .with_max_depth(32)
//!     .with_max_elements(100_000)
//!     .with_max_attribute_bytes(8 * 1024)
//!     .with_max_attributes(256);
//!
//! let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
//! <MulticastGatewayConfiguration schemaVersion="2"
//!     xmlns="urn:dvb:metadata:MulticastSessionConfiguration:2024"
//!     xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
//!   <MulticastSession serviceIdentifier="urn:example:service:1">
//!     <PresentationManifestLocator manifestId="mpd1" contentType="application/dash+xml"
//!         >https://cdn.example/service1/manifest.mpd</PresentationManifestLocator>
//!     <MulticastTransportSession id="ts1" sessionIdleTimeout="30000">
//!       <TransportProtocol protocolIdentifier="urn:dvb:metadata:cs:MulticastTransportProtocolCS:2019:FLUTE" protocolVersion="1"/>
//!       <EndpointAddress>
//!         <NetworkDestinationGroupAddress>239.1.1.1</NetworkDestinationGroupAddress>
//!         <TransportDestinationPort>6000</TransportDestinationPort>
//!       </EndpointAddress>
//!       <BitRate maximum="5000000"/>
//!       <ServiceComponentIdentifier xsi:type="GenericComponentIdentifierType"
//!           manifestIdRef="mpd1" componentIdentifier="video"/>
//!     </MulticastTransportSession>
//!   </MulticastSession>
//! </MulticastGatewayConfiguration>"#;
//!
//! let config = MulticastGatewayConfiguration::parse_str(xml, limits())?;
//! assert_eq!(config.sessions.len(), 1);
//! assert_eq!(config.sessions[0].service_identifier, "urn:example:service:1");
//!
//! let again = MulticastGatewayConfiguration::parse_str(&config.to_xml()?, limits())?;
//! assert_eq!(config, again);
//! # Ok::<(), dvb_mabr::Error>(())
//! # }
//! # #[cfg(not(feature = "std"))]
//! # fn main() {}
//! ```
//!
//! # How do I...
//!
//! - Parse a multicast server configuration and list its services and
//!   endpoints: [`MulticastServerConfiguration`], `examples/server_config.rs`.
//! - Parse a gateway configuration and edit it: [`MulticastGatewayConfiguration`],
//!   `examples/build_session.rs`.
//! - Serialise a configuration back to XML: [`MulticastGatewayConfiguration::to_xml`],
//!   `examples/build_session.rs`.
//! - Read a gateway configuration from a file given on the command line:
//!   [`MulticastGatewayConfiguration::parse_str`], `examples/parse_session.rs`.
//! - Inspect a session's transport and endpoints: [`MulticastTransportSession`],
//!   `examples/server_config.rs`.
//! - Read FEC parameters or unicast repair settings:
//!   [`ForwardErrorCorrectionParameters`], [`UnicastRepairParameters`], no
//!   example yet.
//!
//! # Modules
//!
//! Document roots: [`config`] (server and gateway configuration roots and
//! the baseline namespace), [`session`] (a service and its manifest
//! locators).
//!
//! Delivery: [`transport`] (transport sessions, endpoints, bit rate, security),
//! [`fec`] (forward error correction parameters), [`repair`] (unicast repair),
//! [`carousel`] (in-band object carousel), [`component`] (service component
//! identifiers).
//!
//! Gateway bootstrap and reporting: [`gateway`] (the in-band configuration
//! transport session and macros), [`reporting`] (reporting destinations).
//!
//! Errors: [`error`].
//!
//! # Feature flags
//!
//! - `std` (default): the whole XML API, built on `quick-xml`. Without it only
//!   [`error`] is available.
//!
//! # Spec citations
//!
//! ETSI TS 103 769 V1.2.1: clause 10.2.1 (document roots), 10.2.2 (session and
//! manifest locator), 10.2.3 (transport session, FEC clause 10.2.3.11, carousel
//! clause 10.2.3.14), 10.2.4 (service component identifiers), 10.2.5 (gateway
//! configuration transport session and macros). Transcriptions are under
//! `private/specs-verified/dvb/dvb-mabr/`.
#![cfg_attr(not(feature = "std"), no_std)]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![deny(missing_docs)]

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

extern crate alloc;

pub mod error;

// Everything below reads or writes XML through `quick-xml`, which needs `std`;
// a `no_std` build exposes only [`error`].
#[cfg(feature = "std")]
pub mod carousel;
#[cfg(feature = "std")]
pub mod component;
#[cfg(feature = "std")]
pub mod config;
#[cfg(feature = "std")]
pub mod fec;
#[cfg(feature = "std")]
pub mod gateway;
#[cfg(feature = "std")]
mod parse;
#[cfg(feature = "std")]
pub mod repair;
#[cfg(feature = "std")]
pub mod reporting;
#[cfg(feature = "std")]
mod serialize;
#[cfg(feature = "std")]
pub mod session;
#[cfg(feature = "std")]
pub mod transport;

#[cfg(feature = "std")]
pub use carousel::{InitSegments, ObjectCarousel, PresentationManifests, ResourceLocator};
#[cfg(feature = "std")]
pub use component::ServiceComponentIdentifier;
#[cfg(feature = "std")]
pub use config::{BaselineNamespace, MulticastGatewayConfiguration, MulticastServerConfiguration};
pub use error::{Error, Result};
#[cfg(feature = "std")]
pub use fec::ForwardErrorCorrectionParameters;
#[cfg(feature = "std")]
pub use gateway::{ConfigurationMacro, MulticastGatewayConfigurationTransportSession};
#[cfg(feature = "std")]
pub use parse::{
    NS_EXTENSIBILITY_2024, NS_MULTICAST_SESSION_CONFIGURATION_2019,
    NS_MULTICAST_SESSION_CONFIGURATION_2024, NS_XSI,
};
#[cfg(feature = "std")]
pub use repair::{BaseUrl, UnicastRepairParameters};
#[cfg(feature = "std")]
pub use reporting::{MulticastGatewaySessionReporting, ReportingLocator};
#[cfg(feature = "std")]
pub use session::{MulticastSession, PresentationManifestLocator};
#[cfg(feature = "std")]
pub use transport::{
    BitRate, ContentIngestMethod, EndpointAddress, MulticastTransportSession, TransmissionMode,
    TransportProtocol, TransportSecurity,
};
