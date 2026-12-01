//! RTT Echo Request/Response — VSF TR-06-1:2020 §5.2.6.
//!
//! RIST uses a pair of RTCP APP packets (PT 204, name `"RIST"`) to measure
//! round-trip time. The sender issues an [`RttEcho`] with
//! [`RttEchoKind::Request`] (subtype 2) carrying an arbitrary timestamp; the
//! receiver echoes the timestamp back in an [`RttEcho`] with
//! [`RttEchoKind::Response`] (subtype 3), adding the processing delay in
//! microseconds. Variable-length padding (always a multiple of 4 bytes) can
//! be appended for path-MTU probing.

use alloc::vec::Vec;
use broadcast_core::error::BufferTooShort;
use broadcast_core::len::need_out;

use broadcast_core::{Parse, Serialize};

use crate::error::{Error, Result};
use crate::{
    PT_APP, RIST_APP_NAME, RIST_APP_NAME_U32, RTCP_HEADER_LEN, SUBTYPE_RTT_ECHO_REQUEST,
    SUBTYPE_RTT_ECHO_RESPONSE, WORD_LEN,
};
use rtp_packet::Ssrc;
use rtp_packet::rtcp::{App, CommonHeader};

// ---------------------------------------------------------------------------
// Wire constants
// ---------------------------------------------------------------------------

/// Fixed-payload length of an RTT Echo packet (excluding the common header):
/// SSRC(4) + name(4) + timestamp(8) + processing_delay(4) = 20 bytes.
const RTT_ECHO_BODY_LEN: usize = 20;

/// Byte offsets of `SSRC of media source`, `name` and the timestamp halves
/// and processing delay of the RTT Echo payload (VSF TR-06-1 §5.2.6).
const SSRC_MEDIA_OFFSET: usize = 4;
const NAME_OFFSET: usize = 8;
const TS_MSW_OFFSET: usize = 12;
const TS_LSW_OFFSET: usize = 16;
const PROCESSING_DELAY_OFFSET: usize = 20;

/// Bits in one 32-bit word: the shift joining and splitting the timestamp's
/// two halves.
const WORD_SHIFT: u32 = 32;

/// Total minimum RTT Echo packet length (header + body, no padding):
/// 4 + 20 = 24 bytes = 6 words.
const RTT_ECHO_MIN_LEN: usize = RTCP_HEADER_LEN + RTT_ECHO_BODY_LEN;

// ---------------------------------------------------------------------------
// RttEchoKind — the subtype discriminant
// ---------------------------------------------------------------------------

/// Discriminates an RTT Echo Request (subtype 2) from an RTT Echo Response
/// (subtype 3) — TR-06-1 §5.2.6.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RttEchoKind {
    /// RTT Echo Request (subtype 2). The sender populates `timestamp` with
    /// an arbitrary value and sets `processing_delay_us` to 0.
    Request,
    /// RTT Echo Response (subtype 3). The responder echoes the sender's
    /// `timestamp` and fills in `processing_delay_us` (microseconds).
    Response,
}

impl RttEchoKind {
    /// The wire subtype value.
    pub fn subtype(self) -> u8 {
        match self {
            RttEchoKind::Request => SUBTYPE_RTT_ECHO_REQUEST,
            RttEchoKind::Response => SUBTYPE_RTT_ECHO_RESPONSE,
        }
    }

    /// Decode the subtype byte; returns `Err` for unrecognised values.
    fn from_subtype(subtype: u8) -> Result<Self> {
        match subtype {
            SUBTYPE_RTT_ECHO_REQUEST => Ok(RttEchoKind::Request),
            SUBTYPE_RTT_ECHO_RESPONSE => Ok(RttEchoKind::Response),
            other => Err(Error::InvalidSubtype(other)),
        }
    }

    /// Spec token.
    pub fn name(self) -> &'static str {
        match self {
            RttEchoKind::Request => "RTT Echo Request",
            RttEchoKind::Response => "RTT Echo Response",
        }
    }
}

broadcast_core::impl_spec_display!(RttEchoKind);

// ---------------------------------------------------------------------------
// RttEcho — TR-06-1 §5.2.6
// ---------------------------------------------------------------------------

/// RTT Echo Request/Response — RTCP APP (PT 204, name `"RIST"`,
/// subtype 2 or 3). TR-06-1 §5.2.6.
///
/// # Wire format
///
/// ```text
///  0                   1                   2                   3
///  0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1
/// +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
/// |V=2|0| Subtype |   PT=204     |          Length               |
/// +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
/// |                  SSRC of media source                        |
/// +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
/// |                  name = 0x52495354 ("RIST")                  |
/// +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
/// |         Timestamp, most significant word                     |
/// +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
/// |         Timestamp, least significant word                    |
/// +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
/// |           Processing Delay (microseconds)                    |
/// +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
/// |              Padding bytes (0 or more x 4)                   |
/// +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RttEcho {
    /// Whether this is a Request or Response.
    pub kind: RttEchoKind,
    /// SSRC of the media source.
    pub ssrc_media: u32,
    /// Arbitrary timestamp: set by the requester, echoed by the responder.
    pub timestamp: u64,
    /// Processing delay in microseconds. SHALL be 0 in a Request.
    pub processing_delay_us: u32,
    /// Optional padding for path-MTU probing. Must be a multiple of 4 bytes.
    pub padding: Vec<u8>,
}

impl<'a> Parse<'a> for RttEcho {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let hdr = CommonHeader::parse(bytes)?;

        // TR-06-1 §5.2.6 fixes P = 0: the packet's padding is its own opaque
        // field, so a set P bit would be silently cleared on re-serialize.
        if hdr.padding {
            return Err(Error::PaddingBitSet);
        }

        let kind = RttEchoKind::from_subtype(hdr.count)?;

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
                what: "RTT Echo",
            }));
        }

        if total_len < RTT_ECHO_MIN_LEN {
            return Err(Error::BufferTooShort(BufferTooShort {
                need: RTT_ECHO_MIN_LEN,
                have: total_len,
                what: "RTT Echo",
            }));
        }

        // SSRC of media source.
        let ssrc_media =
            broadcast_core::wire::Reader::at(bytes, SSRC_MEDIA_OFFSET).u32("ssrc_media")?;

        let name = broadcast_core::wire::Reader::at(bytes, NAME_OFFSET).u32("name")?;
        if name != RIST_APP_NAME_U32 {
            return Err(Error::InvalidAppName(name));
        }

        // Timestamp (8 bytes, big-endian u64).
        let ts_msw = broadcast_core::wire::Reader::at(bytes, TS_MSW_OFFSET).u32("ts_msw")?;
        let ts_lsw = broadcast_core::wire::Reader::at(bytes, TS_LSW_OFFSET).u32("ts_lsw")?;
        let timestamp = (u64::from(ts_msw) << WORD_SHIFT) | u64::from(ts_lsw);

        // Processing delay (4 bytes).
        let processing_delay_us = broadcast_core::wire::Reader::at(bytes, PROCESSING_DELAY_OFFSET)
            .u32("processing_delay_us")?;

        // Padding (remaining bytes, if any).
        let padding = if total_len > RTT_ECHO_MIN_LEN {
            bytes[RTT_ECHO_MIN_LEN..total_len].to_vec()
        } else {
            Vec::new()
        };

        Ok(RttEcho {
            kind,
            ssrc_media,
            timestamp,
            processing_delay_us,
            padding,
        })
    }
}

impl Serialize for RttEcho {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        RTT_ECHO_MIN_LEN + self.padding.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "RttEcho")?;
        if !self.padding.len().is_multiple_of(WORD_LEN) {
            return Err(Error::InvalidPaddingLength(self.padding.len()));
        }

        // Header: V=2, P=0, Subtype.
        let length_field = broadcast_core::len::fit_u16(len / WORD_LEN - 1, "RTCP length")?;
        CommonHeader::new(self.kind.subtype(), PT_APP, length_field).write(buf);

        // SSRC of media source.
        buf[4..8].copy_from_slice(&self.ssrc_media.to_be_bytes());

        // APP name = "RIST".
        buf[8..12].copy_from_slice(&RIST_APP_NAME);

        // Timestamp (8 bytes, big-endian).
        buf[TS_MSW_OFFSET..TS_MSW_OFFSET + WORD_LEN]
            .copy_from_slice(&((self.timestamp >> WORD_SHIFT) as u32).to_be_bytes());
        buf[16..20].copy_from_slice(&(self.timestamp as u32).to_be_bytes());

        // Processing delay.
        buf[20..24].copy_from_slice(&self.processing_delay_us.to_be_bytes());

        // Padding.
        if !self.padding.is_empty() {
            buf[24..24 + self.padding.len()].copy_from_slice(&self.padding);
        }

        Ok(len)
    }
}

/// Length of the timestamp and processing delay at the front of the APP data.
const APP_PREFIX_LEN: usize = WORD_LEN + rtp_packet::rtcp::APP_NAME_LEN;
const ECHO_FIXED_DATA_LEN: usize = RTT_ECHO_BODY_LEN - APP_PREFIX_LEN;

impl RttEcho {
    /// This message as the RTCP APP packet it travels in (TR-06-1 §5.2.6).
    ///
    /// # Errors
    ///
    /// [`Error::InvalidPaddingLength`] when the padding is not a multiple of 4
    /// bytes.
    pub fn to_app(&self) -> Result<App> {
        if !self.padding.len().is_multiple_of(WORD_LEN) {
            return Err(Error::InvalidPaddingLength(self.padding.len()));
        }
        let mut data = Vec::with_capacity(ECHO_FIXED_DATA_LEN + self.padding.len());
        data.extend_from_slice(&self.timestamp.to_be_bytes());
        data.extend_from_slice(&self.processing_delay_us.to_be_bytes());
        data.extend_from_slice(&self.padding);
        Ok(App {
            subtype: self.kind.subtype(),
            ssrc: Ssrc::new(self.ssrc_media),
            name: RIST_APP_NAME,
            data,
            padding: None,
        })
    }
}

impl TryFrom<&App> for RttEcho {
    type Error = Error;

    fn try_from(app: &App) -> Result<Self> {
        if app.padding.is_some() {
            return Err(Error::PaddingBitSet);
        }
        let kind = RttEchoKind::from_subtype(app.subtype)?;
        let total_len = RTCP_HEADER_LEN + APP_PREFIX_LEN + app.data.len();
        if total_len < RTT_ECHO_MIN_LEN {
            return Err(Error::BufferTooShort(BufferTooShort {
                need: RTT_ECHO_MIN_LEN,
                have: total_len,
                what: "RTT Echo",
            }));
        }
        let name = u32::from_be_bytes(app.name);
        if name != RIST_APP_NAME_U32 {
            return Err(Error::InvalidAppName(name));
        }
        let mut data = broadcast_core::wire::Reader::at(&app.data, 0);
        let timestamp = data.u64("timestamp")?;
        let processing_delay_us = data.u32("processing_delay_us")?;
        Ok(RttEcho {
            kind,
            ssrc_media: app.ssrc.get(),
            timestamp,
            processing_delay_us,
            padding: data.rest().to_vec(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rtp_packet::rtcp::RTCP_VERSION;

    /// 262 124 bytes of padding push the RTCP `length` field to 65 536, past
    /// its 16-bit wire max (#1129): unfixed, `(len / WORD_LEN - 1) as u16`
    /// silently wrapped, misframing the packet with `Ok`.
    #[test]
    fn oversized_length_field_errors() {
        let echo = RttEcho {
            kind: RttEchoKind::Request,
            ssrc_media: 1,
            timestamp: 0,
            processing_delay_us: 0,
            padding: alloc::vec![0u8; 262_124],
        };
        let mut buf = alloc::vec![0u8; echo.serialized_len()];
        let err = echo.serialize_into(&mut buf).unwrap_err();
        assert!(
            matches!(
                err,
                Error::FieldOverflow(broadcast_core::error::FieldOverflow {
                    field: "RTCP length",
                    ..
                })
            ),
            "expected FieldOverflow for RTCP length, got {err:?}"
        );
    }

    /// The boundary: padding sized so the `length` field is exactly
    /// u16::MAX still serializes and round-trips.
    #[test]
    fn max_length_field_round_trips() {
        let echo = RttEcho {
            kind: RttEchoKind::Request,
            ssrc_media: 1,
            timestamp: 0,
            processing_delay_us: 0,
            padding: alloc::vec![0xAAu8; 262_120],
        };
        let mut buf = alloc::vec![0u8; echo.serialized_len()];
        echo.serialize_into(&mut buf).unwrap();
        let length_field = u16::from_be_bytes([buf[2], buf[3]]);
        assert_eq!(length_field, u16::MAX);
        let parsed = RttEcho::parse(&buf).unwrap();
        assert_eq!(parsed.padding.len(), 262_120);
    }

    #[test]
    fn rtt_echo_request_no_padding() {
        let echo = RttEcho {
            kind: RttEchoKind::Request,
            ssrc_media: 0xAABB_CC00,
            timestamp: 0x0102_0304_0506_0708,
            processing_delay_us: 0,
            padding: Vec::new(),
        };
        let bytes = echo.try_to_bytes().unwrap();
        assert_eq!(bytes.len(), RTT_ECHO_MIN_LEN);
        // V=2, P=0, Subtype=2 -> 0x82
        assert_eq!(bytes[0], 0x82);
        // PT=204
        assert_eq!(bytes[1], PT_APP);
        // APP name = "RIST"
        assert_eq!(&bytes[8..12], b"RIST");
        let parsed = RttEcho::parse(&bytes).unwrap();
        assert_eq!(parsed, echo);
    }

    #[test]
    fn rtt_echo_response_with_padding() {
        let echo = RttEcho {
            kind: RttEchoKind::Response,
            ssrc_media: 0x1234_5678,
            timestamp: 0xDEAD_BEEF_CAFE_BABE,
            processing_delay_us: 42_000,
            padding: alloc::vec![0u8; 8],
        };
        let bytes = echo.try_to_bytes().unwrap();
        assert_eq!(bytes.len(), RTT_ECHO_MIN_LEN + 8);
        // V=2, P=0, Subtype=3 -> 0x83
        assert_eq!(bytes[0], 0x83);
        let parsed = RttEcho::parse(&bytes).unwrap();
        assert_eq!(parsed, echo);
    }

    #[test]
    fn rtt_echo_rejects_bad_subtype() {
        let echo = RttEcho {
            kind: RttEchoKind::Request,
            ssrc_media: 1,
            timestamp: 0,
            processing_delay_us: 0,
            padding: Vec::new(),
        };
        let mut bytes = echo.try_to_bytes().unwrap();
        // Change subtype to 5.
        bytes[0] = (RTCP_VERSION << 6) | 5;
        let err = RttEcho::parse(&bytes).unwrap_err();
        assert!(matches!(err, Error::InvalidSubtype(5)));
    }

    #[test]
    fn rtt_echo_rejects_non_aligned_padding() {
        let echo = RttEcho {
            kind: RttEchoKind::Request,
            ssrc_media: 1,
            timestamp: 0,
            processing_delay_us: 0,
            padding: alloc::vec![0u8; 3], // Not a multiple of 4
        };
        let mut buf = alloc::vec![0u8; echo.serialized_len()];
        let err = echo.serialize_into(&mut buf).unwrap_err();
        assert!(matches!(err, Error::InvalidPaddingLength(3)));
    }

    #[test]
    fn rtt_echo_kind_display() {
        assert_eq!(
            alloc::string::ToString::to_string(&RttEchoKind::Request),
            "RTT Echo Request"
        );
        assert_eq!(
            alloc::string::ToString::to_string(&RttEchoKind::Response),
            "RTT Echo Response"
        );
    }
}
