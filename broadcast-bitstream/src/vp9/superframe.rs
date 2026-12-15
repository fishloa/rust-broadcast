//! Annex B superframe index (VP9 spec v0.6 Annex B §B.1-§B.4, in
//! `private/specs-verified/google/vp9/vp9-03-annex-b-superframes.md`).
//!
//! A sample either carries one frame or a superframe whose index lives in
//! its last at most 34 bytes. An index has two identical one-byte headers
//! (marker `0b110`, size width, frame count minus one) with the frame sizes
//! between them. Each frame size is stored least-significant byte first, as
//! the published conformance test vectors record it; Annex B's `f(SzBytes)`
//! table notation is an erratum against that de facto layout.

use alloc::vec::Vec;
use broadcast_core::range::ByteRange;
use broadcast_core::traits::{Parse, Serialize};

use super::bits::{field_too_long, invalid};
use super::*;
use crate::error::{Error, Result};

/// The superframe index at the end of a sample: the frame sizes in bytes.
///
/// An absent index means one frame covering the whole sample; such a
/// `SuperframeIndex` has one range and no serialized form.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SuperframeIndex {
    sizes: Vec<usize>,
    /// Width chosen by the index, or the width a serializer must use.
    size_bytes: usize,
}

impl SuperframeIndex {
    /// Build an index from the size of every frame in the sample.
    ///
    /// The smallest size width that fits them all is chosen, as Annex B
    /// §B.2 requires; oversized or empty inputs are a typed error.
    pub fn new(sizes: &[usize]) -> Result<Self> {
        if sizes.is_empty() || sizes.len() > MAX_SUPERFRAME_FRAMES {
            return Err(invalid(
                "frames_in_superframe_minus_1",
                sizes.len() as u64,
                "one to eight frames",
            ));
        }
        let largest = *sizes
            .iter()
            .max()
            .ok_or_else(|| invalid("frame_sizes", 0, "at least one frame"))?;
        let mut size_bytes = 1;
        while size_bytes < MAX_FRAME_SIZE_BYTES
            && u64::try_from(largest).unwrap_or(u64::MAX) >= (1u64 << (BITS_PER_BYTE * size_bytes))
        {
            size_bytes += 1;
        }
        if u64::try_from(largest).unwrap_or(u64::MAX) >= (1u64 << (BITS_PER_BYTE * size_bytes)) {
            return Err(invalid(
                "frame_sizes",
                largest as u64,
                "the chosen byte width",
            ));
        }
        Ok(Self {
            sizes: sizes.to_vec(),
            size_bytes,
        })
    }

    /// Frame sizes in order.
    #[must_use]
    pub fn frame_sizes(&self) -> &[usize] {
        &self.sizes
    }

    /// Bytes used for each frame size in the index.
    #[must_use]
    pub const fn size_bytes(&self) -> usize {
        self.size_bytes
    }

    /// Byte ranges of the frames relative to the start of the sample.
    ///
    /// An error means the sizes exceed the sample: a malformed index.
    pub fn frame_ranges(&self, sample_len: usize) -> Result<Vec<ByteRange>> {
        let total: usize = self.sizes.iter().sum();
        if total > sample_len {
            return Err(invalid(
                "frame_sizes",
                total as u64,
                "frame bytes within the sample",
            ));
        }
        let mut out = Vec::with_capacity(self.sizes.len());
        let mut start = 0u64;
        for &size in &self.sizes {
            out.push(ByteRange::new(start, size as u64));
            start = start
                .checked_add(size as u64)
                .ok_or_else(|| invalid("frame_sizes", size as u64, "a representable byte range"))?;
        }
        Ok(out)
    }

    /// Split a whole sample into frame byte ranges, parsing the index at its
    /// end as Annex B §B.4 prescribes. A sample with no valid index is one
    /// frame. The frame ranges exclude the index bytes.
    pub fn split_sample(sample: &[u8], limits: &Vp9Limits) -> Result<Vec<ByteRange>> {
        if sample.len() > limits.max_sample_bytes() {
            return Err(invalid(
                "sample length",
                sample.len() as u64,
                "the caller's sample limit",
            ));
        }
        if sample.is_empty() {
            return Ok(Vec::new());
        }
        let index = match Self::parse_index_at_end(sample) {
            Some(Ok(index)) => index,
            Some(Err(error)) => return Err(error),
            None => return Ok(alloc::vec![ByteRange::new(0, sample.len() as u64)]),
        };
        let sizes_total = index
            .sizes
            .iter()
            .try_fold(0usize, |sum, size| sum.checked_add(*size))
            .ok_or_else(|| invalid("frame_sizes", u64::from(u32::MAX), "a representable total"))?;
        if sizes_total.checked_add(index.serialized_len()) != Some(sample.len()) {
            return Err(invalid(
                "frame_sizes",
                sizes_total as u64,
                "frame sizes plus the index equal the sample length",
            ));
        }
        let ranges = index.frame_ranges(sample.len())?;
        for range in &ranges {
            let offset = usize::try_from(range.offset()).unwrap_or(0);
            if sample
                .get(offset)
                .is_none_or(|byte| u64::from(byte >> FRAME_MARKER_SHIFT) != FRAME_MARKER)
            {
                return Err(invalid(
                    "frame_marker",
                    sample.get(offset).copied().unwrap_or(0) as u64,
                    "a coded frame at every index range",
                ));
            }
        }
        let index_start = sample
            .len()
            .checked_sub(index.serialized_len())
            .ok_or_else(|| invalid("superframe_index", sample.len() as u64, "a complete index"))?;
        let frames_end = ranges.last().and_then(|range| range.end()).unwrap_or(0);
        if frames_end > index_start as u64 {
            return Err(invalid(
                "frame_sizes",
                frames_end,
                "frame bytes before the index",
            ));
        }
        Ok(ranges)
    }

    fn parse_index_at_end(sample: &[u8]) -> Option<Result<Self>> {
        if sample.len() < SUPERFRAME_HEADER_BYTES {
            return None;
        }
        let last = *sample.last()?;
        let header = Header::decode(last)?;
        let total = 2usize.checked_add(header.frame_count * header.size_bytes)?;
        if total > sample.len() || total > SPEC_MAX_SUPERFRAME_INDEX_BYTES {
            return Some(Err(invalid(
                "superframe_index",
                total as u64,
                "an index inside the sample",
            )));
        }
        let start = sample.len() - total;
        let first = Header::decode(sample[start])?;
        if first != header {
            return None;
        }
        Some(Self::decode_sizes(
            &sample[start + 1..sample.len() - 1],
            header,
        ))
    }

    fn decode_sizes(bytes: &[u8], header: Header) -> Result<Self> {
        let expected = header.frame_count * header.size_bytes;
        if bytes.len() != expected {
            return Err(invalid(
                "frame_sizes",
                bytes.len() as u64,
                "a complete size field within the index",
            ));
        }
        let mut sizes = Vec::with_capacity(header.frame_count);
        for frame in bytes.chunks_exact(header.size_bytes) {
            let mut value = 0usize;
            for (shift, byte) in frame.iter().enumerate() {
                value |= usize::from(*byte) << (shift * BITS_PER_BYTE);
            }
            sizes.push(value);
        }
        Ok(Self {
            sizes,
            size_bytes: header.size_bytes,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Header {
    frame_count: usize,
    size_bytes: usize,
}

impl Header {
    fn decode(byte: u8) -> Option<Self> {
        if u64::from(byte >> SUPERFRAME_MARKER_SHIFT) != SUPERFRAME_MARKER {
            return None;
        }
        let size_bytes = usize::from((byte >> FRAME_SIZE_WIDTH_SHIFT) & FRAME_SIZE_WIDTH_MASK) + 1;
        let frame_count = usize::from(byte & FRAME_COUNT_MASK) + 1;
        Some(Self {
            frame_count,
            size_bytes,
        })
    }

    fn encode(&self) -> u8 {
        ((SUPERFRAME_MARKER as u8) << SUPERFRAME_MARKER_SHIFT)
            | (((self.size_bytes - 1) as u8) << FRAME_SIZE_WIDTH_SHIFT)
            | ((self.frame_count - 1) as u8)
    }
}

impl<'a> Parse<'a> for SuperframeIndex {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        if bytes.len() < SUPERFRAME_HEADER_BYTES {
            return Err(field_too_long(
                "superframe_index",
                SUPERFRAME_HEADER_BYTES,
                bytes.len(),
            ));
        }
        let header = Header::decode(bytes[bytes.len() - 1]).ok_or_else(|| {
            invalid(
                "superframe_marker",
                u64::from(bytes[bytes.len() - 1]),
                "0b110",
            )
        })?;
        let total = SUPERFRAME_HEADER_BYTES + header.frame_count * header.size_bytes;
        if bytes.len() != total {
            return Err(invalid(
                "superframe_index",
                bytes.len() as u64,
                "exactly one index",
            ));
        }
        if Header::decode(bytes[0]) != Some(header) {
            return Err(invalid(
                "superframe_header",
                u64::from(bytes[0]),
                "a header matching the final byte",
            ));
        }
        Self::decode_sizes(&bytes[1..bytes.len() - 1], header)
    }
}

impl Serialize for SuperframeIndex {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        SUPERFRAME_HEADER_BYTES + self.sizes.len() * self.size_bytes
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        if buf.len() < len {
            return Err(field_too_long("superframe_index", len, buf.len()));
        }
        let header = Header {
            frame_count: self.sizes.len(),
            size_bytes: self.size_bytes,
        };
        let byte = header.encode();
        buf[0] = byte;
        buf[len - 1] = byte;
        for (frame, size) in buf[1..len - 1]
            .chunks_exact_mut(self.size_bytes)
            .zip(&self.sizes)
        {
            for (byte_index, byte) in frame.iter_mut().enumerate() {
                *byte = (size >> (byte_index * BITS_PER_BYTE)) as u8;
            }
        }
        Ok(len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index_round_trips_and_detects_a_broken_marker() {
        let index = SuperframeIndex::new(&[100, 200]).unwrap();
        let bytes = index.try_to_bytes().unwrap();
        assert_eq!(bytes.len(), 4);
        assert_eq!(SuperframeIndex::parse(&bytes).unwrap(), index);
        let mut broken = bytes.clone();
        *broken.last_mut().unwrap() ^= 0b111;
        assert!(SuperframeIndex::parse(&broken).is_err());
    }

    #[test]
    fn published_vector_index_sizes_are_little_endian() {
        let limits = Vp9Limits::for_profile(broadcast_core::Profile::Embedded);
        let index = SuperframeIndex::new(&[4682, 1740, 5193]).unwrap();
        let bytes = index.try_to_bytes().unwrap();
        assert_eq!(bytes, [0xca, 0x4a, 0x12, 0xcc, 0x06, 0x49, 0x14, 0xca]);
        assert_eq!(SuperframeIndex::parse(&bytes).unwrap(), index);
        let mut sample = alloc::vec![0x82u8; 11615];
        sample.extend_from_slice(&bytes);
        let ranges = SuperframeIndex::split_sample(&sample, &limits).unwrap();
        assert_eq!(ranges.len(), 3);
        assert_eq!(ranges[0].len(), 4682);
        assert_eq!(ranges[1].len(), 1740);
        assert_eq!(ranges[2].len(), 5193);
    }

    #[test]
    fn a_marker_without_a_repeated_header_is_one_frame() {
        let limits = Vp9Limits::for_profile(broadcast_core::Profile::Embedded);
        let index = SuperframeIndex::new(&[4, 6]).unwrap();
        let index_bytes = index.try_to_bytes().unwrap();
        let mut sample = alloc::vec![0x82u8; 10];
        sample.extend_from_slice(&index_bytes);
        let start = sample.len() - index.serialized_len();
        sample[start] ^= 0b001;
        assert_eq!(
            SuperframeIndex::split_sample(&sample, &limits)
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn a_sample_without_an_index_is_one_frame() {
        let limits = Vp9Limits::for_profile(broadcast_core::Profile::Embedded);
        let ranges = SuperframeIndex::split_sample(&[0, 1, 2, 3, 4], &limits).unwrap();
        assert_eq!(ranges.len(), 1);
        assert_eq!(ranges[0].offset(), 0);
        assert_eq!(ranges[0].end(), Some(5));
    }

    #[test]
    fn a_sample_with_an_index_splits_into_frames() {
        let limits = Vp9Limits::for_profile(broadcast_core::Profile::Embedded);
        let index = SuperframeIndex::new(&[4, 6]).unwrap();
        let index_bytes = index.try_to_bytes().unwrap();
        let mut sample = alloc::vec![0x82u8; 10];
        sample.extend_from_slice(&index_bytes);
        let ranges = SuperframeIndex::split_sample(&sample, &limits).unwrap();
        assert_eq!(ranges.len(), 2);
        assert_eq!((ranges[0].offset(), ranges[0].end()), (0, Some(4)));
        assert_eq!((ranges[1].offset(), ranges[1].end()), (4, Some(10)));
    }
}
