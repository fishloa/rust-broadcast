//! Interleaved (`$`-framed) binary data — RFC 2326 §10.12.
//!
//! When RTSP is carried over TCP, media (RTP) and control (RTCP) packets may be
//! interleaved with RTSP messages on the same connection, each wrapped in a
//! 4-byte framing prefix, per `private/specs-verified/rtp/rtsp-runtime/interleaved-framing.md`:
//!
//! ```text
//! | '$' (0x24) | channel id | length (u16 big-endian) | payload (length bytes) |
//! ```
//!
//! [`InterleavedFrame`] models one such block. [`parse_frames`] is the streaming
//! demultiplexer: given a byte buffer that may contain several complete frames
//! followed by a partial tail, it returns the complete frames plus the number of
//! unconsumed bytes, so the caller can retain the partial tail for the next read.

use crate::error::{Error, FrameError, Result};
use bytes::Bytes;

/// The `$` magic byte that prefixes an interleaved data block (RFC 2326 §10.12).
pub const MAGIC: u8 = 0x24;

/// Length of the interleaved framing prefix: `$` + channel + u16 length.
pub const HEADER_LEN: usize = 4;

/// Byte offset of the 2-byte payload-length field in an interleaved frame.
const LENGTH_OFFSET: usize = 2;

/// One interleaved binary data block (RFC 2326 §10.12): a channel id and a
/// payload (exactly one upper-layer PDU, e.g. one RTP packet). `Debug` prints only the length of the
/// payload.
#[derive(Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct InterleavedFrame {
    /// Channel identifier, as negotiated by `interleaved=` in the Transport
    /// header. By convention even = RTP, odd = RTCP.
    pub channel: u8,
    /// The framed payload bytes.
    pub payload: Bytes,
}

impl core::fmt::Debug for InterleavedFrame {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("InterleavedFrame")
            .field("channel", &self.channel)
            .field("payload_bytes", &self.payload.len())
            .finish()
    }
}

impl InterleavedFrame {
    /// Creates a frame for `channel` carrying `payload`.
    pub fn new(channel: u8, payload: impl Into<Bytes>) -> Self {
        InterleavedFrame {
            channel,
            payload: payload.into(),
        }
    }

    /// The serialized length of this frame (`4 + payload.len()`).
    pub fn serialized_len(&self) -> usize {
        HEADER_LEN + self.payload.len()
    }

    /// Serializes the frame to a fresh `Vec<u8>` (`$`, channel, u16-be length,
    /// payload).
    ///
    /// Returns an error if the payload exceeds the 16-bit length field.
    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        let mut out = Vec::with_capacity(self.serialized_len());
        self.serialize_into(&mut out)?;
        Ok(out)
    }

    /// Serializes `channel` + `payload` (a borrow, NOT an owned `Vec`) into a
    /// fresh `Vec<u8>` — the zero-copy-write path for a caller holding a slice
    /// (e.g. an RTP packet), avoiding the `payload.to_vec()` a
    /// [`new`](Self::new)-then-[`to_bytes`](Self::to_bytes) pair needs.
    ///
    /// Returns an error if the payload exceeds the 16-bit length field.
    pub fn slice_to_bytes(channel: u8, payload: &[u8]) -> Result<Vec<u8>> {
        let len: u16 = u16::try_from(payload.len())
            .map_err(|_| Error::InterleavedFrame(FrameError::TooLong { len: payload.len() }))?;
        let mut out = Vec::with_capacity(HEADER_LEN + payload.len());
        out.push(MAGIC);
        out.push(channel);
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(payload);
        Ok(out)
    }

    /// Appends the serialized frame to `out`.
    ///
    /// Returns an error if the payload exceeds the 16-bit length field.
    pub fn serialize_into(&self, out: &mut Vec<u8>) -> Result<()> {
        let len: u16 = u16::try_from(self.payload.len()).map_err(|_| {
            Error::InterleavedFrame(FrameError::TooLong {
                len: self.payload.len(),
            })
        })?;
        out.push(MAGIC);
        out.push(self.channel);
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(&self.payload);
        Ok(())
    }

    /// Parses a single frame from the front of `buf`.
    ///
    /// On success returns the frame and the number of bytes consumed
    /// (`4 + payload len`). Returns `Ok(None)` if `buf` does not yet contain a
    /// complete frame (need more bytes). Returns an error if the leading byte is
    /// not the `$` magic.
    pub fn parse(buf: &[u8]) -> Result<Option<(InterleavedFrame, usize)>> {
        if buf.len() < HEADER_LEN {
            return Ok(None);
        }
        if buf[0] != MAGIC {
            return Err(Error::InterleavedFrame(FrameError::BadMagic {
                found: buf[0],
            }));
        }
        let channel = buf[1];
        let len = u16::from_be_bytes([buf[LENGTH_OFFSET], buf[LENGTH_OFFSET + 1]]) as usize;
        let total = HEADER_LEN + len;
        if buf.len() < total {
            return Ok(None);
        }
        let frame = InterleavedFrame {
            channel,
            payload: buf[HEADER_LEN..total].to_vec().into(),
        };
        Ok(Some((frame, total)))
    }
}

/// Streaming demultiplexer for a run of interleaved frames (RFC 2326 §10.12).
///
/// Parses as many complete frames as `buf` contains, starting at offset 0, and
/// returns them together with the count of trailing bytes that form an
/// incomplete frame (the "remainder"). The caller keeps `buf[buf.len() -
/// remainder ..]` and prepends it to the next chunk.
///
/// This function assumes the buffer starts on a frame boundary (a `$`). It is
/// used by the engine only after it has classified the leading byte as `$`;
/// mixed RTSP-message / `$`-frame streams are dispatched at a higher level.
pub fn parse_frames(buf: &[u8]) -> Result<(Vec<InterleavedFrame>, usize)> {
    let mut frames = Vec::new();
    let mut offset = 0usize;
    while offset < buf.len() {
        match InterleavedFrame::parse(&buf[offset..])? {
            Some((frame, consumed)) => {
                frames.push(frame);
                offset += consumed;
            }
            None => break, // partial frame at the tail
        }
    }
    Ok((frames, buf.len() - offset))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_frame_round_trip() {
        let payload: Vec<u8> = (0u8..17).collect();
        let frame = InterleavedFrame::new(0, payload.clone());
        let bytes = frame.to_bytes().unwrap();
        assert_eq!(bytes[0], MAGIC);
        assert_eq!(bytes[1], 0);
        assert_eq!(&bytes[2..4], &(payload.len() as u16).to_be_bytes());
        let (parsed, consumed) = InterleavedFrame::parse(&bytes).unwrap().unwrap();
        assert_eq!(parsed, frame);
        assert_eq!(consumed, bytes.len());
    }

    #[test]
    fn slice_to_bytes_matches_to_bytes_for_the_same_payload() {
        // The borrow-based zero-copy path must produce byte-identical output to
        // the owned `new`+`to_bytes` path, and round-trip back to the frame.
        let payload: Vec<u8> = (0u8..40).collect();
        let owned = InterleavedFrame::new(3, payload.clone())
            .to_bytes()
            .unwrap();
        let borrowed = InterleavedFrame::slice_to_bytes(3, &payload).unwrap();
        assert_eq!(owned, borrowed);
        let (parsed, consumed) = InterleavedFrame::parse(&borrowed).unwrap().unwrap();
        assert_eq!(consumed, borrowed.len());
        assert_eq!(parsed.channel, 3);
        assert_eq!(parsed.payload, payload);
    }

    #[test]
    fn slice_to_bytes_rejects_an_over_long_payload() {
        let too_long = vec![0u8; usize::from(u16::MAX) + 1];
        assert!(matches!(
            InterleavedFrame::slice_to_bytes(0, &too_long),
            Err(crate::error::Error::InterleavedFrame(..))
        ));
    }

    #[test]
    fn frame_channel_byte_reflects_channel() {
        let f = InterleavedFrame::new(1u8, vec![9u8, 8, 7]);
        let bytes = f.to_bytes().unwrap();
        assert_eq!(bytes[0], MAGIC);
        assert_eq!(bytes[1], 1, "channel byte must reflect channel 1");
        assert_eq!(u16::from_be_bytes([bytes[2], bytes[3]]), 3);
        let (parsed, consumed) = InterleavedFrame::parse(&bytes).unwrap().unwrap();
        assert_eq!(consumed, bytes.len());
        assert_eq!(parsed.channel, 1);
        assert_eq!(parsed.payload, vec![9, 8, 7]);
    }

    #[test]
    fn two_frames_plus_partial_returns_two_and_remainder() {
        let f0 = InterleavedFrame::new(0, vec![0xAA; 10]);
        let f1 = InterleavedFrame::new(1, vec![0xBB; 4]);
        let mut buf = Vec::new();
        buf.extend_from_slice(&f0.to_bytes().unwrap());
        buf.extend_from_slice(&f1.to_bytes().unwrap());
        // A partial third frame: a full header claiming 8 bytes but only 3 present.
        let partial = [MAGIC, 0x00, 0x00, 0x08, 1, 2, 3];
        buf.extend_from_slice(&partial);

        let (frames, remainder) = parse_frames(&buf).unwrap();
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0], f0);
        assert_eq!(frames[1], f1);
        assert_eq!(remainder, partial.len());
        assert_eq!(&buf[buf.len() - remainder..], &partial);
    }

    #[test]
    fn header_only_partial_is_remainder() {
        let buf = [MAGIC, 0x00];
        let (frames, remainder) = parse_frames(&buf).unwrap();
        assert!(frames.is_empty());
        assert_eq!(remainder, 2);
    }

    #[test]
    fn wrong_magic_bites() {
        let buf = [b'R', 0, 0, 1, 9];
        assert!(matches!(
            InterleavedFrame::parse(&buf),
            Err(crate::error::Error::InterleavedFrame(..))
        ));
    }

    #[test]
    fn a_zero_length_payload_frame_is_complete_at_its_header() {
        let (frame, consumed) = InterleavedFrame::parse(&[MAGIC, 5, 0, 0])
            .unwrap()
            .expect("a complete frame with an empty payload");
        assert_eq!(consumed, 4);
        assert_eq!(frame.channel, 5);
        assert!(frame.payload.is_empty());
    }

    #[test]
    fn serialized_len_is_the_four_byte_prefix_plus_the_payload() {
        let frame = InterleavedFrame::new(1, vec![0u8; 10]);
        assert_eq!(frame.serialized_len(), 14);
        let bytes = frame.to_bytes().unwrap();
        assert_eq!(bytes.len(), 14);
        assert_eq!(frame.serialized_len(), bytes.len());
    }
}
