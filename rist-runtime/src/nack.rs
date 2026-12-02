//! NACK message types for RIST Simple Profile (VSF TR-06-1:2020).
//!
//! Two NACK formats are defined:
//!
//! - [`rtp_packet::rtcp::GenericNack`] — RFC 4585 §6.2.1, PT 205 (Transport-Layer Feedback),
//!   FMT 1. Bitmask-based: each FCI entry names one lost packet and a 16-bit
//!   bitmask covering the next 16 sequence numbers.
//!
//! - [`RangeNack`] — RIST-specific, RTCP APP (PT 204), subtype 0,
//!   name `"RIST"` (`0x52495354`). Range-based: each entry names a starting
//!   sequence number and a count of additional consecutive missing packets.
//!   TR-06-1 §5.3.2.2 limits each packet to at most 16 range entries.

use alloc::vec::Vec;
use broadcast_core::error::BufferTooShort;
use broadcast_core::len::need_out;

use broadcast_core::{Parse, Serialize};

use crate::error::{Error, Result};
use crate::{
    PT_APP, RIST_APP_NAME, RIST_APP_NAME_U32, RTCP_HEADER_LEN, SUBTYPE_RANGE_NACK, WORD_LEN,
};
use rtp_packet::Ssrc;
use rtp_packet::rtcp::{APP_NAME_LEN, App, CommonHeader, RtcpPadding};

/// The end of the unpadded body of the `total_len`-byte sub-packet at the
/// front of `bytes` (RFC 3550 §6.4.1): `total_len` when the P bit is clear,
/// otherwise `total_len` minus the padding count (RIST-W5, #1086: the bit used
/// to be ignored, so padding words parsed as FCI entries).
fn unpadded_end(bytes: &[u8], padded: bool, total_len: usize) -> Result<usize> {
    if !padded {
        return Ok(total_len);
    }
    let count = rtp_packet::rtcp::padding_count(&bytes[RTCP_HEADER_LEN..total_len])?;
    Ok(total_len - count)
}

/// The RFC 3550 §6.4.1 padding octets of a padded sub-packet (everything the
/// count covers except the count byte itself, which is re-derived on
/// serialize), plus validation that the unpadded body ends on a whole entry:
/// a count that leaves a partial FCI / range entry behind is neither entry
/// nor padding and is rejected rather than silently dropped.
fn padding_region(
    bytes: &[u8],
    total_len: usize,
    end: usize,
    min_len: usize,
    entry_len: usize,
) -> Result<Vec<u8>> {
    if end == total_len {
        return Ok(Vec::new());
    }
    if !(end - min_len).is_multiple_of(entry_len) {
        return Err(Error::InvalidPaddingCount {
            count: total_len - end,
            body: total_len - RTCP_HEADER_LEN,
        });
    }
    Ok(bytes[end..total_len - 1].to_vec())
}

/// Validate a caller-set padding region (`padding.len() + 1` is the RFC 3550
/// count byte, which must fit a `u8` and keep the packet word-aligned) and
/// return the total padding length including the count byte (0 = no padding).
fn padding_total(padding: &[u8], body: usize) -> Result<usize> {
    if padding.is_empty() {
        return Ok(0);
    }
    let count = padding.len() + 1;
    if count > usize::from(u8::MAX) || !count.is_multiple_of(WORD_LEN) {
        return Err(Error::InvalidPaddingCount { count, body });
    }
    Ok(count)
}

/// Length of an unpadded body of `body_len` bytes plus its preserved padding
/// region and the count byte.
fn padded_len(body_len: usize, padding: &[u8]) -> usize {
    body_len + padding.len() + usize::from(!padding.is_empty())
}

/// Serialize a sub-packet: `write_body` writes the unpadded packet, then the
/// preserved padding region, the count byte, the P bit and the length field
/// are applied on top.
fn serialize_padded(
    body_len: usize,
    padding: &[u8],
    buf: &mut [u8],
    write_body: impl FnOnce(&mut [u8]) -> Result<usize>,
) -> Result<usize> {
    let len = padded_len(body_len, padding);
    need_out(buf, len, "serialize_padded")?;
    let written = write_body(buf)?;
    let pad = padding_total(padding, written - RTCP_HEADER_LEN)?;
    if pad > 0 {
        let total = written + pad;
        let length_field = broadcast_core::len::fit_u16(total / WORD_LEN - 1, "RTCP length")?;
        let mut hdr = CommonHeader::parse(buf)?;
        hdr.padding = true;
        hdr.length = length_field;
        hdr.write(buf);
        buf[written..total - 1].copy_from_slice(padding);
        buf[total - 1] = pad as u8;
    }
    Ok(len)
}

// ---------------------------------------------------------------------------
// Wire constants
// ---------------------------------------------------------------------------

/// Maximum number of range entries per Range NACK (TR-06-1 §5.3.2.2).
///
/// `pub(crate)` (rather than private) so `crate::arq`'s receiver-side
/// engine can cap its own coalesced NACK output at the identical wire limit
/// instead of repeating the `16` literal.
pub(crate) const MAX_RANGE_ENTRIES: usize = 16;

/// Byte offsets of the media SSRC in a range NACK, whose header carries no
/// sender SSRC, and of the `APP` name after it (TR-06-1 §5.2.1).
const RANGE_SSRC_MEDIA_OFFSET: usize = 4;
const RANGE_APP_NAME_OFFSET: usize = 8;

/// Minimum RangeNack packet length: header(4) + SSRC(4) + name(4) = 12 bytes.
const RANGE_NACK_MIN_LEN: usize = RTCP_HEADER_LEN + WORD_LEN + APP_NAME_LEN;
/// Size of one Range NACK entry: start(2) + additional(2) = 4 bytes.
const RANGE_ENTRY_LEN: usize = 4;

/// Offset of the additional-count field within a range-NACK entry.
const RANGE_ADDITIONAL_OFFSET: usize = 2;

// ---------------------------------------------------------------------------
// RangeNack — TR-06-1 §5.3.2.2, RTCP APP (PT 204), Subtype 0, name "RIST"
// ---------------------------------------------------------------------------

/// A single Range NACK entry (TR-06-1 §5.3.2.2).
///
/// Identifies a contiguous run of lost packets: `start` is the RTP sequence
/// number of the first lost packet, `additional` is the number of *additional*
/// consecutive lost packets (0 means a single packet is lost).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PacketRange {
    /// RTP sequence number of the first missing packet.
    pub start: u16,
    /// Number of additional consecutive missing packets (0 = single packet).
    pub additional: u16,
}

/// Range NACK — RIST-specific RTCP APP (PT 204, subtype 0, name `"RIST"`).
///
/// An alternative NACK format to [`rtp_packet::rtcp::GenericNack`] that uses sequence-number
/// ranges instead of bitmasks, more efficient for large contiguous losses.
/// TR-06-1 §5.3.2.2 limits each packet to at most 16 range entries.
///
/// # Wire format
///
/// ```text
///  0                   1                   2                   3
///  0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1
/// +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
/// |V=2|P| Sub=0  |   PT=204     |          length               |
/// +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
/// |                  SSRC of media source                        |
/// +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
/// |                  name = 0x52495354 ("RIST")                  |
/// +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
/// |  Missing Pkt Seq Start       | Num addtl missing pkts       |
/// +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RangeNack {
    /// SSRC of the media source whose packets are lost.
    pub ssrc_media: u32,
    /// Range entries, each identifying a contiguous run of lost packets.
    /// At most 16 per packet (TR-06-1 §5.3.2.2).
    pub ranges: Vec<PacketRange>,
    /// RFC 3550 §6.4.1 padding octets, excluding the trailing count byte
    /// (re-derived: `padding.len() + 1`). Empty when the P bit is clear.
    /// Preserved so a padded Range NACK re-serializes byte-identically;
    /// non-empty requires `padding.len() + 1` to be a multiple of 4 and at
    /// most 255.
    pub padding: Vec<u8>,
}

impl<'a> Parse<'a> for RangeNack {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let hdr = CommonHeader::parse(bytes)?;
        if hdr.count != SUBTYPE_RANGE_NACK {
            return Err(Error::InvalidSubtype(hdr.count));
        }
        if hdr.packet_type != PT_APP {
            return Err(Error::InvalidPacketType {
                expected: PT_APP,
                got: hdr.packet_type,
            });
        }

        let total_len = hdr.total_len();
        if bytes.len() < total_len {
            return Err(Error::BufferTooShort(BufferTooShort {
                need: total_len,
                have: bytes.len(),
                what: "Range NACK",
            }));
        }

        if total_len < RANGE_NACK_MIN_LEN {
            return Err(Error::BufferTooShort(BufferTooShort {
                need: RANGE_NACK_MIN_LEN,
                have: total_len,
                what: "Range NACK",
            }));
        }

        // SSRC of media source.
        let ssrc_media =
            broadcast_core::wire::Reader::at(bytes, RANGE_SSRC_MEDIA_OFFSET).u32("ssrc_media")?;

        let name = broadcast_core::wire::Reader::at(bytes, RANGE_APP_NAME_OFFSET).u32("name")?;
        if name != RIST_APP_NAME_U32 {
            return Err(Error::InvalidAppName(name));
        }

        let end = unpadded_end(bytes, hdr.padding, total_len)?;
        if end < RANGE_NACK_MIN_LEN {
            return Err(Error::BufferTooShort(BufferTooShort {
                need: RANGE_NACK_MIN_LEN,
                have: end,
                what: "Range NACK",
            }));
        }
        let data_bytes = end - RANGE_NACK_MIN_LEN;
        let range_count = data_bytes / RANGE_ENTRY_LEN;
        if range_count > MAX_RANGE_ENTRIES {
            return Err(Error::TooManyRanges {
                max: MAX_RANGE_ENTRIES,
                got: range_count,
            });
        }
        let mut ranges = Vec::with_capacity(range_count);
        let mut off = RANGE_NACK_MIN_LEN;
        for _ in 0..range_count {
            let start = u16::from_be_bytes([bytes[off], bytes[off + 1]]);
            let additional = u16::from_be_bytes([
                bytes[off + RANGE_ADDITIONAL_OFFSET],
                bytes[off + RANGE_ADDITIONAL_OFFSET + 1],
            ]);
            ranges.push(PacketRange { start, additional });
            off += RANGE_ENTRY_LEN;
        }

        let padding = padding_region(bytes, total_len, end, RANGE_NACK_MIN_LEN, RANGE_ENTRY_LEN)?;
        Ok(RangeNack {
            ssrc_media,
            ranges,
            padding,
        })
    }
}

impl RangeNack {
    /// Length of the unpadded packet; the preserved `padding` is not counted
    /// (see [`GenericNack::body_len`]).
    pub(crate) fn body_len(&self) -> usize {
        RANGE_NACK_MIN_LEN + self.ranges.len() * RANGE_ENTRY_LEN
    }
}

impl Serialize for RangeNack {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        padded_len(self.body_len(), &self.padding)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        serialize_padded(self.body_len(), &self.padding, buf, |b| self.write_body(b))
    }
}

impl RangeNack {
    /// Serialize the unpadded packet (`P = 0`); returns its length.
    pub(crate) fn write_body(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.body_len();
        need_out(buf, len, "RangeNack")?;
        if self.ranges.len() > MAX_RANGE_ENTRIES {
            return Err(Error::TooManyRanges {
                max: MAX_RANGE_ENTRIES,
                got: self.ranges.len(),
            });
        }

        // Header: V=2, P=0, Subtype=0. Provably fits u16 given the
        // `MAX_RANGE_ENTRIES` check above, but checked via `fit_u16` anyway
        // (#1108/RIST-W4) rather than relying on that invariant never
        // changing out from under this cast.
        let length_field = broadcast_core::len::fit_u16(len / WORD_LEN - 1, "RTCP length")?;
        CommonHeader::new(SUBTYPE_RANGE_NACK, PT_APP, length_field).write(buf);

        // SSRC of media source.
        buf[4..8].copy_from_slice(&self.ssrc_media.to_be_bytes());

        // APP name = "RIST".
        buf[8..12].copy_from_slice(&RIST_APP_NAME);

        // Range entries.
        let mut off = RANGE_NACK_MIN_LEN;
        for range in &self.ranges {
            buf[off..off + RANGE_ADDITIONAL_OFFSET].copy_from_slice(&range.start.to_be_bytes());
            buf[off + RANGE_ADDITIONAL_OFFSET..off + RANGE_ENTRY_LEN]
                .copy_from_slice(&range.additional.to_be_bytes());
            off += RANGE_ENTRY_LEN;
        }

        Ok(len)
    }
}

impl RangeNack {
    /// This message as the RTCP APP packet it travels in (TR-06-1 §5.3.2.2).
    ///
    /// # Errors
    ///
    /// [`Error::TooManyRanges`] past 16 entries, [`Error::InvalidPaddingCount`]
    /// for a padding region that does not fit its count octet or keep the
    /// packet word aligned.
    pub fn to_app(&self) -> Result<App> {
        if self.ranges.len() > MAX_RANGE_ENTRIES {
            return Err(Error::TooManyRanges {
                max: MAX_RANGE_ENTRIES,
                got: self.ranges.len(),
            });
        }
        padding_total(&self.padding, self.body_len() - RTCP_HEADER_LEN)?;
        let padding = if self.padding.is_empty() {
            None
        } else {
            Some(RtcpPadding::with_fill(&self.padding)?)
        };
        let mut data = Vec::with_capacity(self.ranges.len() * RANGE_ENTRY_LEN);
        for range in &self.ranges {
            data.extend_from_slice(&range.start.to_be_bytes());
            data.extend_from_slice(&range.additional.to_be_bytes());
        }
        Ok(App {
            subtype: SUBTYPE_RANGE_NACK,
            ssrc: Ssrc::new(self.ssrc_media),
            name: RIST_APP_NAME,
            data,
            padding,
        })
    }
}

impl TryFrom<&App> for RangeNack {
    type Error = Error;

    fn try_from(app: &App) -> Result<Self> {
        if app.subtype != SUBTYPE_RANGE_NACK {
            return Err(Error::InvalidSubtype(app.subtype));
        }
        let name = u32::from_be_bytes(app.name);
        if name != RIST_APP_NAME_U32 {
            return Err(Error::InvalidAppName(name));
        }
        let range_count = app.data.len() / RANGE_ENTRY_LEN;
        if range_count > MAX_RANGE_ENTRIES {
            return Err(Error::TooManyRanges {
                max: MAX_RANGE_ENTRIES,
                got: range_count,
            });
        }
        let padding_len = app.padding.as_ref().map_or(0, |p| p.octets().len());
        if padding_len > 0 && !app.data.len().is_multiple_of(RANGE_ENTRY_LEN) {
            return Err(Error::InvalidPaddingCount {
                count: padding_len,
                body: RANGE_NACK_MIN_LEN - RTCP_HEADER_LEN + app.data.len() + padding_len,
            });
        }
        let ranges = app
            .data
            .chunks_exact(RANGE_ENTRY_LEN)
            .map(|entry| PacketRange {
                start: u16::from_be_bytes([entry[0], entry[1]]),
                additional: u16::from_be_bytes([
                    entry[RANGE_ADDITIONAL_OFFSET],
                    entry[RANGE_ADDITIONAL_OFFSET + 1],
                ]),
            })
            .collect();
        Ok(RangeNack {
            ssrc_media: app.ssrc.get(),
            ranges,
            padding: app
                .padding
                .as_ref()
                .map_or_else(Vec::new, |p| p.fill().to_vec()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rtp_packet::Ssrc;
    use rtp_packet::rtcp::{GenericNack, NackFci, PT_RTPFB, RTCP_VERSION};

    /// 65 534 FCI entries push the RTCP `length` field (words - 1) to 65 536,
    /// past its 16-bit wire max (#1129): unfixed, `(len / WORD_LEN - 1) as
    /// u16` silently wrapped, misframing the packet with `Ok`.
    #[test]
    fn generic_nack_oversized_length_field_errors() {
        let nack = GenericNack {
            sender_ssrc: Ssrc::new(1),
            media_ssrc: Ssrc::new(2),
            entries: alloc::vec![NackFci { pid: 0, blp: 0 }; 65534],
            padding: None,
        };
        let mut buf = alloc::vec![0u8; nack.serialized_len()];
        let err = nack.serialize_into(&mut buf).unwrap_err();
        assert!(
            matches!(
                err,
                rtp_packet::rtcp::Error::InvalidValue(v) if v.field == "rtcp_length"
            ),
            "expected FieldOverflow for RTCP length, got {err:?}"
        );
    }

    /// The boundary: exactly 65 533 FCI entries (`length` field = 65535,
    /// u16::MAX) still serializes and round-trips.
    #[test]
    fn generic_nack_max_length_field_round_trips() {
        let nack = GenericNack {
            sender_ssrc: Ssrc::new(1),
            media_ssrc: Ssrc::new(2),
            entries: alloc::vec![NackFci { pid: 7, blp: 0xAB }; 65533],
            padding: None,
        };
        let mut buf = alloc::vec![0u8; nack.serialized_len()];
        nack.serialize_into(&mut buf).unwrap();
        let length_field = u16::from_be_bytes([buf[2], buf[3]]);
        assert_eq!(length_field, u16::MAX);
        let parsed = GenericNack::parse(&buf).unwrap();
        assert_eq!(parsed.entries.len(), 65533);
    }

    #[test]
    fn nack_fci_single() {
        let nack = GenericNack {
            sender_ssrc: Ssrc::new(0x1111_2222),
            media_ssrc: Ssrc::new(0x3333_4444),
            entries: alloc::vec![NackFci {
                pid: 1000,
                blp: 0x000F,
            }],
            padding: None,
        };
        let bytes = nack.try_to_bytes().unwrap();
        // V=2, P=0, FMT=1 -> 0x81
        assert_eq!(bytes[0], 0x81);
        // PT=205
        assert_eq!(bytes[1], PT_RTPFB);
        let parsed = GenericNack::parse(&bytes).unwrap();
        assert_eq!(parsed, nack);
    }

    #[test]
    fn range_nack_single() {
        let rn = RangeNack {
            ssrc_media: 0xAABB_CC00,
            ranges: alloc::vec![PacketRange {
                start: 100,
                additional: 0,
            }],
            padding: Vec::new(),
        };
        let bytes = rn.try_to_bytes().unwrap();
        // V=2, P=0, Subtype=0 -> 0x80
        assert_eq!(bytes[0], 0x80);
        // PT=204
        assert_eq!(bytes[1], PT_APP);
        // APP name = "RIST"
        assert_eq!(&bytes[8..12], b"RIST");
        let parsed = RangeNack::parse(&bytes).unwrap();
        assert_eq!(parsed, rn);
    }

    #[test]
    fn range_nack_rejects_bad_name() {
        let rn = RangeNack {
            ssrc_media: 0xAABB_CC00,
            ranges: alloc::vec![PacketRange {
                start: 100,
                additional: 0,
            }],
            padding: Vec::new(),
        };
        let mut bytes = rn.try_to_bytes().unwrap();
        // Corrupt the name field.
        bytes[8] = b'X';
        let err = RangeNack::parse(&bytes).unwrap_err();
        assert!(matches!(err, Error::InvalidAppName(_)));
    }

    #[test]
    fn generic_nack_rejects_bad_fmt() {
        let nack = GenericNack {
            sender_ssrc: Ssrc::new(1),
            media_ssrc: Ssrc::new(2),
            entries: alloc::vec![NackFci { pid: 1, blp: 0 }],
            padding: None,
        };
        let mut bytes = nack.try_to_bytes().unwrap();
        // Change FMT from 1 to 2 (keep V=2, P=0).
        bytes[0] = (RTCP_VERSION << 6) | 2;
        let err = GenericNack::parse(&bytes).unwrap_err();
        assert!(matches!(
            err,
            rtp_packet::rtcp::Error::InvalidFmt {
                expected: 1,
                got: 2,
                ..
            }
        ));
    }

    #[test]
    fn range_nack_too_many_ranges_serialize() {
        let rn = RangeNack {
            ssrc_media: 1,
            ranges: (0..17)
                .map(|i| PacketRange {
                    start: i * 10,
                    additional: 5,
                })
                .collect(),
            padding: Vec::new(),
        };
        let mut buf = alloc::vec![0u8; rn.serialized_len()];
        let err = rn.serialize_into(&mut buf).unwrap_err();
        assert!(matches!(err, Error::TooManyRanges { max: 16, got: 17 }));
    }

    #[test]
    fn range_nack_too_many_ranges_parse() {
        // Build a wire packet with 17 range entries (exceeds the 16 limit).
        let entry_count: usize = 17;
        let total_words = 3 + entry_count; // header(1) + SSRC(1) + name(1) + entries
        let total_bytes = total_words * 4;
        let mut buf = alloc::vec![0u8; total_bytes];
        // V=2, P=0, Subtype=0
        buf[0] = 0x80;
        // PT=204
        buf[1] = PT_APP;
        // length = total_words - 1
        let length_field = (total_words - 1) as u16;
        buf[2..4].copy_from_slice(&length_field.to_be_bytes());
        // SSRC
        buf[4..8].copy_from_slice(&1u32.to_be_bytes());
        // APP name = "RIST"
        buf[8..12].copy_from_slice(b"RIST");
        // 17 range entries (all zeros is fine)
        let err = RangeNack::parse(&buf).unwrap_err();
        assert!(matches!(err, Error::TooManyRanges { max: 16, got: 17 }));
    }
}
