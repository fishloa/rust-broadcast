//! DVB SimulCrypt head-end CA message framing (ETSI TS 103 197 V1.5.1): the
//! generic TLV message that a head-end's conditional-access components
//! (ECM generator, EMM generator, multiplexer, SCS) exchange over TCP, with
//! the `message_type` and `parameter_type` registries of the ECMG-SCS,
//! EMMG/PDG-MUX and C(P)SIG-(P)SIG interfaces.
//!
//! It depends only on `broadcast-core`; `dvb-csa` is the cipher the control
//! words feed and `dvb-ci`/`dvb-ci-runtime` are the receiver-side counterpart.
//! The crate is signalling only and `no_std` + `alloc`: it opens no sockets,
//! runs no protocol state machine and does no cryptography, so control words,
//! ECMs, EMMs and datagrams are opaque borrowed bytes. The 16-bit type spaces
//! are interface-scoped and the interface is not on the wire, so parsing takes
//! an [`Interface`] hint ([`SimulcryptMessage::parse_on`]); the message has no
//! `Parse` impl for that reason.
//!
//! # Quickstart
//!
//! Build a `channel_setup`, serialize it and parse it back on the same
//! interface:
//!
//! ```rust
//! use broadcast_core::traits::Serialize;
//! use dvb_simulcrypt::{
//!     EcmgScsMessageType, EcmgScsParameterType, Interface, MessageType, Parameter,
//!     ParameterType, SimulcryptMessage,
//! };
//!
//! let ecm_channel_id = [0x00, 0x2A];
//! let super_cas_id = [0x00, 0x01, 0x00, 0x02];
//! let msg = SimulcryptMessage::new(
//!     Interface::EcmgScs.protocol_version(),
//!     MessageType::EcmgScs(EcmgScsMessageType::ChannelSetup),
//!     vec![
//!         Parameter::new(
//!             ParameterType::EcmgScs(EcmgScsParameterType::EcmChannelId),
//!             &ecm_channel_id,
//!         ),
//!         Parameter::new(
//!             ParameterType::EcmgScs(EcmgScsParameterType::SuperCasId),
//!             &super_cas_id,
//!         ),
//!     ],
//! );
//!
//! let mut buf = vec![0u8; msg.serialized_len()];
//! msg.serialize_into(&mut buf)?;
//! assert_eq!(SimulcryptMessage::parse_on(Interface::EcmgScs, &buf)?, msg);
//! # Ok::<(), dvb_simulcrypt::Error>(())
//! ```
//!
//! # How do I...
//!
//! - Build and serialize a message: [`SimulcryptMessage::new`], [`Parameter`],
//!   `examples/build_channel_setup.rs`.
//! - Parse a message captured on an interface: [`SimulcryptMessage::parse_on`],
//!   `examples/parse_cw_provision.rs`.
//! - Find one parameter in a message: [`SimulcryptMessage::find`],
//!   `examples/parse_cw_provision.rs`.
//! - Split a TCP byte stream into messages: [`SimulcryptMessage::frame_len`],
//!   `examples/frame_stream.rs`.
//! - Name a message or parameter type code: [`MessageType`], [`ParameterType`],
//!   `examples/build_channel_setup.rs`.
//! - Work with the ECMG-SCS registries: [`EcmgScsMessageType`],
//!   [`EcmgScsParameterType`], `examples/parse_cw_provision.rs`; the error
//!   status table [`EcmgErrorStatus`] has no example yet.
//! - Work with the EMMG/PDG-MUX registries: [`EmmgMuxMessageType`],
//!   [`EmmgMuxParameterType`], [`DataType`], no example yet.
//!
//! # Modules
//!
//! The crate has no public modules; everything is re-exported at the root.
//! Framing: [`SimulcryptMessage`], [`Parameter`], [`HEADER_LEN`],
//! [`PARAMETER_HEADER_LEN`]. Interface dispatch: [`Interface`],
//! [`MessageType`], [`ParameterType`]. ECMG-SCS: [`EcmgScsMessageType`],
//! [`EcmgScsParameterType`], [`EcmgErrorStatus`]. EMMG/PDG-MUX:
//! [`EmmgMuxMessageType`], [`EmmgMuxParameterType`], [`EmmgErrorStatus`],
//! [`DataType`], [`SectionTspktFlag`]. C(P)SIG-(P)SIG: [`CpSigMessageType`],
//! [`CpSigParameterType`]. Errors: [`Error`], [`Result`].
//!
//! # Feature flags
//!
//! - `std` (default): links `std`; off gives `no_std` + `alloc`.
//! - `serde`: `serde::Serialize` derives on the public types.
//!
//! # Spec citations
//!
//! ETSI TS 103 197 V1.5.1: section 4.4.1 and Table 1b (`generic_message`),
//! Table 2 (protocol version), clause 5 (ECMG-SCS; Tables 3, 5 and 6), clause 6
//! (EMMG/PDG-MUX; Tables 7 and 8, section 6.2.3 `DataType`) and clause 8
//! (C(P)SIG-(P)SIG; Table 36); transcriptions under
//! `private/specs-verified/dvb/dvb-simulcrypt/`.
#![no_std]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![deny(missing_docs)]

extern crate alloc;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

mod error;
mod message;
mod registry;

pub use error::{Error, Result};
pub use message::{HEADER_LEN, PARAMETER_HEADER_LEN, Parameter, SimulcryptMessage};
pub use registry::{
    CpSigMessageType, CpSigParameterType, DataType, EcmgErrorStatus, EcmgScsMessageType,
    EcmgScsParameterType, EmmgErrorStatus, EmmgMuxMessageType, EmmgMuxParameterType, Interface,
    MessageType, ParameterType, SectionTspktFlag,
};
