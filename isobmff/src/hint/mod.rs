//! Hint-track boxes — ISO/IEC 14496-12:2026 §9.1, §9.3, §9.4.
//!
//! Transcription: `private/specs-verified/mpeg/isobmff/iso-iec-14496-12-2026.md`.
//!
//! | Box | Type | Clause | Container |
//! |-----|------|--------|-----------|
//! | [`HintInformationBox`] | `hnti` | §9.1.4 | `udta` (movie and track) |
//! | [`RtpHintInformation`] | `rtp ` | §9.1.4.2 | `hnti` (movie) |
//! | [`SdpHintInformation`] | `sdp ` | §9.1.4.3 | `hnti` (track) |
//! | [`HintStatisticsBox`] | `hinf` | §9.1.5 | `udta` (track) |
//! | [`TimescaleEntryBox`] | `tims` | §9.1.2.1 | RTP sample entry |
//! | [`TimeOffsetBox`] | `tsro` | §9.1.2.1 | RTP sample entry |
//! | [`SequenceOffsetBox`] | `snro` | §9.1.2.1 | RTP sample entry |
//! | [`TimestampSynchronyBox`] | `tssy` | §9.4.1.2 | RTP reception entry |
//! | [`ReceivedSsrcBox`] | `rssr` | §9.4.1.2 | RTP reception entry |
//! | [`SrtpProcessBox`] | `srpp` | §9.1.2.2 | SRTP sample entry |
//! | [`RtpHdrExtBox`] | `rtpx` | §9.4.1.4 | `extra_data_tlv` |
//! | [`ReceivedCsrcBox`] | `rcsr` | §9.4.1.4 | `extra_data_tlv` |
//! | [`PatBox`] | `tPAT` | §9.3.3.2 | MPEG-2 TS sample entry |
//! | [`PmtBox`] | `tPMT` | §9.3.3.2 | MPEG-2 TS sample entry |
//! | [`TsTimingBox`] | `tsti` | §9.3.3.2 | MPEG-2 TS sample entry |
//! | [`InitialSampleTimeBox`] | `istm` | §9.3.3.2 | MPEG-2 TS sample entry |
//!
//! The sample entries themselves ([`HintSampleEntry`]) parse and serialize the
//! per-format fixed fields and keep every child in wire order. One hint
//! sample's bytes are typed by [`RtpSample`] (server and reception tracks share
//! the format, §9.1.3); the reader reports samples as opaque bytes and never
//! interprets them.

use alloc::boxed::Box;
use alloc::vec::Vec;

use broadcast_core::len::{fit_mask, fit_u16, fit_u32, need_in, need_out};
use broadcast_core::wire::{Reader, Writer};
use broadcast_core::{Parse, Serialize};

use crate::box_support::OpaqueBox;
use crate::box_types::{
    BOX_HEADER_MIN_SIZE, BOX_TYPE_SIZE, FULLBOX_EXTRA_SIZE, FULLBOX_FLAGS_MASK, box_len, parse_box,
    write_box_header, write_full_box_header,
};
use crate::error::{Error, Result};
use broadcast_core::error::BufferTooShort;

/// Four-CC of the Hint Information Box (`hnti`, §9.1.4).
pub const HNTI: [u8; BOX_TYPE_SIZE] = *b"hnti";
/// Four-CC of the RTP information box (`rtp `, §9.1.4.2).
pub const RTP: [u8; BOX_TYPE_SIZE] = *b"rtp ";
/// Four-CC of the SDP information box (`sdp `, §9.1.4.3).
pub const SDP: [u8; BOX_TYPE_SIZE] = *b"sdp ";
/// Four-CC of the Hint Statistics Box (`hinf`, §9.1.5).
pub const HINF: [u8; BOX_TYPE_SIZE] = *b"hinf";
/// Four-CC of the Max Rate Box (`maxr`, §9.1.5).
pub const MAXR: [u8; BOX_TYPE_SIZE] = *b"maxr";
/// Four-CC of the Payload Type Box (`payt`, §9.1.5).
pub const PAYT: [u8; BOX_TYPE_SIZE] = *b"payt";
/// Four-CC of the Timescale Entry Box (`tims`, §9.1.2).
pub const TIMS: [u8; BOX_TYPE_SIZE] = *b"tims";
/// Four-CC of the Time Offset Box (`tsro`, §9.1.2).
pub const TSRO: [u8; BOX_TYPE_SIZE] = *b"tsro";
/// Four-CC of the Sequence Offset Box (`snro`, §9.1.2).
pub const SNRO: [u8; BOX_TYPE_SIZE] = *b"snro";
/// Four-CC of the Timestamp Synchrony Box (`tssy`, §9.4.1.2).
pub const TSSY: [u8; BOX_TYPE_SIZE] = *b"tssy";
/// Four-CC of the Received SSRC Box (`rssr`, §9.4.1.2).
pub const RSSR: [u8; BOX_TYPE_SIZE] = *b"rssr";
/// Four-CC of the SRTP Process Box (`srpp`, §9.1.2.2).
pub const SRPP: [u8; BOX_TYPE_SIZE] = *b"srpp";
/// Four-CC of the RTP Header Extension TLV (`rtpx`, §9.4.1.4).
pub const RTPX: [u8; BOX_TYPE_SIZE] = *b"rtpx";
/// Four-CC of the Received CSRC Box (`rcsr`, §9.4.1.4).
pub const RCSR: [u8; BOX_TYPE_SIZE] = *b"rcsr";
/// Four-CC of the PAT Box (`tPAT`, §9.3.3.2).
pub const TPAT: [u8; BOX_TYPE_SIZE] = *b"tPAT";
/// Four-CC of the PMT Box (`tPMT`, §9.3.3.2).
pub const TPMT: [u8; BOX_TYPE_SIZE] = *b"tPMT";
/// Four-CC of the TS Timing Box (`tsti`, §9.3.3.2).
pub const TSTI: [u8; BOX_TYPE_SIZE] = *b"tsti";
/// Four-CC of the Initial Sample Time Box (`istm`, §9.3.3.2).
pub const ISTM: [u8; BOX_TYPE_SIZE] = *b"istm";
/// Four-CC of the ISO ReceivedCryptoContextIdBox (`ccid`, §9.4.3.2.2).
pub const CCID: [u8; BOX_TYPE_SIZE] = *b"ccid";

const U8_LEN: usize = 1;
const IP_VERSION_V4: u8 = 4;
const IP_VERSION_V6: u8 = 6;
const U16_LEN: usize = core::mem::size_of::<u16>();
const U32_LEN: usize = core::mem::size_of::<u32>();
const U64_LEN: usize = core::mem::size_of::<u64>();
const PID_MASK: u16 = 0x1FFF;
const RESERVED3_MASK: u16 = 0xE000;
const RESERVED3_SHIFT: u32 = 13;
const TSTI_METHOD_SHIFT: u32 = 15;
const TSTI_RESERVED_MASK: u16 = 0x6000;
const TSTI_RESERVED_SHIFT: u32 = 13;
const TSSY_SYNC_MASK: u8 = 0x03;
const RTP_SAMPLE_ENTRY_FIXED_LEN: usize = U16_LEN + U16_LEN + U32_LEN;
const MPEG2TS_SAMPLE_ENTRY_FIXED_LEN: usize = U16_LEN + U16_LEN + U8_LEN + U8_LEN + U8_LEN;
const MPEG2TS_PRECOMPUTED_ONLY: u8 = 0x80;
const MPEG2TS_RESERVED_MASK: u8 = 0x7F;
const FD_HINT_SAMPLE_ENTRY_FIXED_LEN: usize = U16_LEN + U16_LEN + U16_LEN + U16_LEN;
const SRPP_FIXED_LEN: usize = 4 * U32_LEN;

fn opaque_from_child(child: &crate::box_types::BoxItem<'_>) -> OpaqueBox {
    OpaqueBox {
        box_type: child.four_cc(),
        data: child.payload().to_vec(),
        to_end: child.to_end(),
        largesize: child.has_largesize(),
    }
}

/// Parse a whole box and require its declared four-CC.
fn typed_box<'a>(
    bytes: &'a [u8],
    fourcc: &[u8; BOX_TYPE_SIZE],
    what: &'static str,
) -> Result<crate::box_types::BoxItem<'a>> {
    let item = parse_box(bytes)?.0;
    if item.four_cc() != *fourcc {
        return Err(Error::InvalidInput(what));
    }
    Ok(item)
}

// ---------------------------------------------------------------------------

mod entries;
mod hinf;
mod hnti;
mod rtp;
mod srtp;

pub use entries::*;
pub use hinf::*;
pub use hnti::*;
pub use rtp::*;
pub use srtp::*;

#[cfg(test)]
mod tests;
