//! VBI (Vertical Blanking Interval) data carriage in DVB (ETSI EN 301 775
//! §4): the PES data field with its typed data units for VPS, WSS, Closed
//! Captioning, EBU and Inverted Teletext and monochrome 4:2:2 luminance
//! samples, serialised back byte for byte. With the `teletext` feature it also
//! decodes a carried Teletext block per ETSI EN 300 706 into page text.
//!
//! It sits after `mpeg-ts` and `mpeg-pes` in a pipeline (they hand it the data
//! field that follows the PES header) and before `caption-convert`, which turns
//! assembled page text into cues. It depends on `broadcast-common` and
//! `broadcast-core`, is `no_std` + `alloc`, and does not interpret WSS codes,
//! VPS fields or CEA-608 characters.
//!
//! # Quickstart
//!
//! Build a data field from typed units, serialise it and parse it back:
//!
//! ```rust
//! use dvb_vbi::{DataField, DataUnit, LineHeader, VpsDataField, WssDataField};
//!
//! let vps = DataUnit::vps(VpsDataField {
//!     header: LineHeader::new(true, 16),
//!     vps_data_block: [0u8; 13],
//! });
//! let wss = DataUnit::wss(WssDataField::new(LineHeader::new(true, 23), 0x1234));
//! let field = DataField::new(0x10, vec![vps, wss]);
//!
//! let mut buf = vec![0u8; field.serialized_len()];
//! field.serialize_into(&mut buf)?;
//! assert_eq!(DataField::parse(&buf)?, field);
//! # Ok::<(), dvb_vbi::Error>(())
//! ```
//!
//! # How do I...
//!
//! - Parse a captured data field: [`DataField`], `examples/parse_data_field.rs`.
//! - Build a data field from VPS, WSS and Teletext units: [`DataUnit`],
//!   `examples/build_data_field.rs`.
//! - Inspect the payload of a unit: [`DataUnitPayload`],
//!   `examples/parse_data_field.rs`.
//! - Compose a Teletext subtitle page into text: [`teletext::PageAssembler`],
//!   `examples/teletext_page.rs`.
//! - Composed styled rows for one page transmission:
//!   [`teletext::PageAssembler::styled_rows`] and
//!   [`teletext::PageAssembler::push`] returning a [`teletext::CompletedPage`],
//!   no example yet.
//! - Read a Teletext page header: [`teletext::PageHeader`], no example yet.
//! - Decode Hamming 8/4 bytes: [`teletext::decode_hamming_8_4`], no example
//!   yet.
//!
//! # Modules
//!
//! [`teletext`] (feature `teletext`) holds the EN 300 706 decode: Hamming 8/4,
//! packet addresses, page headers, national options, Latin G0 characters and
//! the page assembler.
//!
//! The wire layer is re-exported at the root: [`DataField`], [`DataUnit`],
//! [`DataUnitId`], [`DataUnitPayload`], [`LineHeader`], the per-service fields
//! ([`TeletextDataField`], [`VpsDataField`], [`WssDataField`],
//! [`ClosedCaptioningDataField`], [`MonochromeDataField`]) and [`Error`].
//!
//! # Feature flags
//!
//! - `std` (default): links `std` and the `std::error::Error` impls.
//! - `teletext` (default): the [`teletext`] module.
//! - `serde`: `serde::Serialize` on public types.
//!
//! # Spec citations
//!
//! ETSI EN 301 775 V1.2.1: §4.4.1 (PES data field, Tables 1 to 3), §4.5
//! (EBU and Inverted Teletext), §4.6 (VPS), §4.7 (WSS), §4.8 (Closed
//! Captioning), §4.9 (monochrome 4:2:2 samples). ETSI EN 300 706 V1.2.1: §7.1
//! (packet structure), §7.2.1 (page termination), §8.1 and §8.2 (FEC), §9.3.1
//! (page header), §12.2 Table 26 (spacing attributes), §15.1 and §15.2
//! (national options). Transcriptions are under
//! `private/specs-verified/dvb/timed-metadata/teletext-subtitles.md` and
//! `private/specs-verified/dvb/timed-metadata/teletext-spacing-attributes.md`.
#![no_std]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![deny(missing_docs)]

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

extern crate alloc;

mod data_unit_id;
mod error;
mod line_header;
mod payload;
#[cfg(feature = "teletext")]
#[cfg_attr(docsrs, doc(cfg(feature = "teletext")))]
pub mod teletext;

pub use data_unit_id::{
    DataUnitId, ID_CLOSED_CAPTIONING, ID_EBU_TELETEXT_NON_SUBTITLE, ID_EBU_TELETEXT_SUBTITLE,
    ID_INVERTED_TELETEXT, ID_MONOCHROME_422_SAMPLES, ID_STUFFING, ID_VPS, ID_WSS,
};
pub use error::{Error, Result};
pub use line_header::{LINE_HEADER_LEN, LineHeader, RESERVED_PREFIX};
pub use payload::{
    CC_FIELD_LEN, ClosedCaptioningDataField, DataField, DataUnit, DataUnitPayload,
    FRAMING_CODE_EBU, FRAMING_CODE_INVERTED, MONO_HEADER_LEN, MonochromeDataField,
    TELETEXT_DATA_UNIT_LENGTH, TELETEXT_FIELD_LEN, TXT_DATA_BLOCK_LEN, TeletextDataField,
    VPS_DATA_BLOCK_LEN, VPS_FIELD_LEN, VpsDataField, WSS_DATA_BLOCK_MASK, WSS_FIELD_LEN,
    WSS_RESERVED_TAIL, WssDataField,
};
#[cfg(feature = "teletext")]
#[cfg_attr(docsrs, doc(cfg(feature = "teletext")))]
pub use teletext::{
    MosaicBlocks, MosaicLayout, NationalOption, PacketAddress, PageAssembler, PageHeader,
    StyledCell, StyledRow, StyledSpan, TeletextColour, TeletextStyle, decode_hamming_8_4,
    decode_packet_address, encode_hamming_8_4, latin_g0_char,
};
