#![doc = include_str!("../README.md")]
#![no_std]
#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]
extern crate alloc;
#[cfg(feature = "std")]
extern crate std;

pub mod bitrate;
pub mod descriptor_loop;
pub mod error;
pub mod mux;
pub mod owned;
pub mod pcr;
pub mod pid;
#[cfg(feature = "std")]
pub mod reader;
pub mod resync;
pub mod section;
pub mod ts;
pub mod ts_dup;
pub mod unit;

pub use error::{Error, Result};
pub use owned::OwnedTsPacket;
pub use ts::{
    AdaptationField, AdaptationFieldControl, AdaptationFieldExtension, ContinuityCounter, Ltw,
    LtwOffset, MAX_DATAGRAM_PAYLOAD, Pcr, PiecewiseRate, ScramblingControl, SeamlessSplice,
    TS_BYTES_PER_DATAGRAM, TS_PACKET_SIZE, TS_PACKETS_PER_DATAGRAM, TS_SYNC_BYTE, TsHeader,
    TsPacket,
};
