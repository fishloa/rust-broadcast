//! `ATMOSFrame` element — RDD 29:2019 §2.1/§4.2/§5.2.
//!
//! The top-level container: the entire audio frame is a single `ATMOSFrame`
//! element, whose sub-elements ([`crate::AnyElement`]) carry all of the
//! frame's bed/object metadata and audio essence.

use alloc::vec::Vec;
use broadcast_core::len::{need_in, need_out};

use broadcast_core::bits::{BitReader, BitWriter};
use broadcast_core::{Parse, Serialize};

use crate::AnyElement;
use crate::element::{ELEMENT_ID_ATMOS_FRAME, element_header_len, write_element_header};
use crate::error::{BitResultExt, Error, Result};
use crate::frame_rate::FrameRate;
use crate::plex::{plex_bits, read_plex, write_plex};
use crate::util::BITS_PER_BYTE;

/// The 2-bit `SampleRate` field (§5.2.2 Table 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum SampleRate {
    /// `0x0` — 48000 samples per second.
    Hz48000,
    /// `0x1` — 96000 samples per second.
    Hz96000,
    /// `0x2`/`0x3` — reserved.
    Reserved(u8),
}

impl SampleRate {
    /// The spec token for this value ("reserved" for the reserved arm).
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Hz48000 => "48000 Hz",
            Self::Hz96000 => "96000 Hz",
            Self::Reserved(_) => "reserved",
        }
    }

    fn from_bits(bits: u64) -> Self {
        match bits {
            0x0 => Self::Hz48000,
            0x1 => Self::Hz96000,
            other => Self::Reserved(other as u8),
        }
    }

    fn to_bits(self) -> u64 {
        match self {
            Self::Hz48000 => 0x0,
            Self::Hz96000 => 0x1,
            Self::Reserved(v) => u64::from(v),
        }
    }
}

broadcast_core::impl_spec_display!(SampleRate, Reserved);

/// The 2-bit `BitDepth` field (§5.2.3 Table 3). "Only 24-bits per audio
/// sample are currently supported" (spec's own emphasis).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum BitDepth {
    /// `0x1` — 24 bits per audio sample.
    Bits24,
    /// `0x0`, `0x2`, `0x3` — reserved.
    Reserved(u8),
}

impl BitDepth {
    /// The spec token for this value ("reserved" for the reserved arm).
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Bits24 => "24 bits",
            Self::Reserved(_) => "reserved",
        }
    }

    fn from_bits(bits: u64) -> Self {
        match bits {
            0x1 => Self::Bits24,
            other => Self::Reserved(other as u8),
        }
    }

    fn to_bits(self) -> u64 {
        match self {
            Self::Bits24 => 0x1,
            Self::Reserved(v) => u64::from(v),
        }
    }
}

broadcast_core::impl_spec_display!(BitDepth, Reserved);

/// The `ATMOSFrame` element (§2.1/§4.2/§5.2): the entire Dolby Atmos frame.
#[derive(Debug, Clone, PartialEq)]
pub struct AtmosFrame<'a> {
    /// `ATMOSVersion` — this crate implements version `1` (§5.2.1).
    pub version: u8,
    /// `SampleRate` (§5.2.2 Table 2).
    pub sample_rate: SampleRate,
    /// `BitDepth` (§5.2.3 Table 3).
    pub bit_depth: BitDepth,
    /// `FrameRate` (§5.2.4 Table 4). Also determines `NumPanSubBlocks` for
    /// any [`crate::ObjectDefinition1`] sub-elements (§5.4.1 Table 7).
    pub frame_rate: FrameRate,
    /// `MaxRendered` — maximum audio assets rendered during playback
    /// (§5.2.5).
    pub max_rendered: u32,
    /// The frame's sub-elements, in wire order (`SubElementCount`, §5.2.6,
    /// is `elements.len()`, not stored separately).
    pub elements: Vec<AnyElement<'a>>,
}

/// `ATMOSVersion` this crate implements ("This document describes the
/// protocol with ATMOSVersion = 1", §5.2.1).
pub const ATMOS_VERSION: u8 = 1;

/// Plex(8) container width of the element header and count fields (§5.1.1).
const PLEX_BASE_WIDTH: u32 = 8;
/// `SampleRate` and `BitDepth` are each a small sub-byte field (§5.2.1).
const SMALL_FIELD_BITS: u32 = 2;
/// `FrameRate` is a 4-bit field (§5.2.1).
const FRAME_RATE_BITS: u32 = 4;
impl<'a> AtmosFrame<'a> {
    /// Build a new `ATMOSFrame`.
    #[must_use]
    pub fn new(
        sample_rate: SampleRate,
        bit_depth: BitDepth,
        frame_rate: FrameRate,
        max_rendered: u32,
        elements: Vec<AnyElement<'a>>,
    ) -> Self {
        Self {
            version: ATMOS_VERSION,
            sample_rate,
            bit_depth,
            frame_rate,
            max_rendered,
            elements,
        }
    }

    fn body_len(&self) -> usize {
        // ATMOSVersion(8) + SampleRate(2) + BitDepth(2) + FrameRate(4) = 16
        // bits, already byte-aligned -- ByteAlign() is a genuine no-op here.
        let mut bits: u32 = u8::BITS + SMALL_FIELD_BITS + SMALL_FIELD_BITS + FRAME_RATE_BITS;
        bits += plex_bits(u64::from(self.max_rendered), PLEX_BASE_WIDTH);
        bits += plex_bits(self.elements.len() as u64, PLEX_BASE_WIDTH);
        let mut bytes = (bits as usize) / BITS_PER_BYTE;
        for e in &self.elements {
            bytes += e.serialized_len();
        }
        bytes
    }

    /// Reject an [`AnyElement::ObjectDefinition1`] sub-element whose
    /// `pan_sub_blocks.len()` does not match this frame's own
    /// `frame_rate.num_pan_sub_blocks()` (RD-W1, #1114). `ObjectDefinition1`
    /// alone cannot check this itself — it doesn't own `frame_rate` — so a
    /// mismatch would otherwise serialize `Ok` bytes that
    /// [`Self::parse`]/`ObjectDefinition1::parse_with_frame_rate` (driven by
    /// this same frame's `FrameRate`) walks the wrong number of pan-sub-block
    /// loop iterations against.
    fn validate_pan_sub_block_counts(&self) -> Result<()> {
        for e in &self.elements {
            // Only an ObjectDefinition1 needs Table 7: a frame with a reserved
            // FrameRate and no such element parses, so it must serialize.
            if let AnyElement::ObjectDefinition1(obj) = e
                && obj.pan_sub_blocks.len() != usize::from(self.frame_rate.num_pan_sub_blocks()?)
            {
                return Err(Error::InvalidValue(
                    broadcast_core::error::InvalidValue::new(
                        "ATMOSFrame.elements[].pan_sub_blocks.len()",
                        obj.pan_sub_blocks.len() as u64,
                        "pan_sub_blocks.len() must equal frame_rate.num_pan_sub_blocks()",
                    ),
                ));
            }
        }
        Ok(())
    }
}

impl<'a> Parse<'a> for AtmosFrame<'a> {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let mut r = BitReader::new(bytes);
        let element_id = read_plex(&mut r, PLEX_BASE_WIDTH, "ElementID")? as u32;
        if element_id != ELEMENT_ID_ATMOS_FRAME {
            return Err(Error::UnexpectedElementId {
                expected: ELEMENT_ID_ATMOS_FRAME,
                found: element_id,
            });
        }
        let element_size = read_plex(&mut r, PLEX_BASE_WIDTH, "ElementSize")?;
        debug_assert!(r.is_byte_aligned());
        let header_len = r.bits_read() / BITS_PER_BYTE;
        let element_size = usize::try_from(element_size).map_err(|_| {
            Error::InvalidValue(broadcast_core::error::InvalidValue::new(
                "ElementSize",
                element_size,
                "does not fit in this platform's usize",
            ))
        })?;
        let body_end = header_len
            .checked_add(element_size)
            .ok_or(Error::InvalidValue(
                broadcast_core::error::InvalidValue::new(
                    "ElementSize",
                    element_size as u64,
                    "overflowed usize",
                ),
            ))?;
        need_in(bytes, body_end, "ATMOSFrame body")?;
        let body = &bytes[header_len..body_end];

        let mut br = BitReader::new(body);
        let version = br
            .read_bits(u8::BITS, "version")
            .ctx("ATMOSFrame.ATMOSVersion")? as u8;
        let sample_rate = SampleRate::from_bits(
            br.read_bits(SMALL_FIELD_BITS, "sample_rate")
                .ctx("ATMOSFrame.SampleRate")?,
        );
        let bit_depth = BitDepth::from_bits(
            br.read_bits(SMALL_FIELD_BITS, "bit_depth")
                .ctx("ATMOSFrame.BitDepth")?,
        );
        let frame_rate = FrameRate::from_bits(
            br.read_bits(FRAME_RATE_BITS, "frame_rate")
                .ctx("ATMOSFrame.FrameRate")?,
        );
        let max_rendered = read_plex(&mut br, PLEX_BASE_WIDTH, "ATMOSFrame.MaxRendered")? as u32;
        br.align_to_byte(); // ByteAlign() -- a no-op given the fixed 16-bit
        // header above, kept for parser symmetry with
        // the other elements' genuine AlignBits.
        let sub_element_count = read_plex(&mut br, PLEX_BASE_WIDTH, "ATMOSFrame.SubElementCount")?;
        debug_assert!(br.is_byte_aligned());

        let mut offset = br.bits_read() / BITS_PER_BYTE;
        // `sub_element_count` is a Plex field read straight from the input, so
        // it is attacker-controlled and effectively unbounded — Plex escalates
        // 8 -> 16 -> 32 bits, so twelve bytes encode a count of 0x7FFF_FFFF.
        //
        // REJECT an impossible count rather than merely capping the reserve.
        // Every sub-element consumes at least one byte of `body`, so a count
        // exceeding the bytes remaining cannot describe this frame and the
        // input is malformed. Capping alone would still be correct-ish, but it
        // is untestable: `Vec::with_capacity(2^31)` SUCCEEDS under ordinary
        // overcommit and only AddressSanitizer refuses it, so a cap can be
        // verified by the fuzzer and by nothing else. An explicit error is
        // observable, so it can carry a regression test.
        let remaining = body.len().saturating_sub(offset);
        if sub_element_count > remaining as u64 {
            return Err(Error::InvalidValue(
                broadcast_core::error::InvalidValue::new(
                    "ATMOSFrame.SubElementCount",
                    sub_element_count,
                    "exceeds the bytes remaining in the frame body",
                ),
            ));
        }
        let mut elements = Vec::with_capacity(sub_element_count as usize);
        for _ in 0..sub_element_count {
            let (element, consumed) =
                AnyElement::parse_with_frame_rate(&body[offset..], Some(frame_rate))?;
            offset += consumed;
            elements.push(element);
        }
        if offset != body.len() {
            return Err(Error::InvalidValue(
                broadcast_core::error::InvalidValue::new(
                    "ATMOSFrame",
                    (body.len() - offset) as u64,
                    "trailing bytes remain after SubElementCount elements",
                ),
            ));
        }

        Ok(Self {
            version,
            sample_rate,
            bit_depth,
            frame_rate,
            max_rendered,
            elements,
        })
    }
}

impl Serialize for AtmosFrame<'_> {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        let body_len = self.body_len();
        element_header_len(ELEMENT_ID_ATMOS_FRAME, body_len) + body_len
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        self.validate_pan_sub_block_counts()?;
        let body_len = self.body_len();
        let need = element_header_len(ELEMENT_ID_ATMOS_FRAME, body_len) + body_len;
        need_out(buf, need, "AtmosFrame")?;
        write_element_header(&mut buf[..need], ELEMENT_ID_ATMOS_FRAME, body_len)?;
        let header_len = need - body_len;

        let fixed_part_bytes;
        {
            let mut w = BitWriter::new(&mut buf[header_len..need]);
            w.write_bits(u64::from(self.version), u8::BITS, "version")
                .ctx("ATMOSFrame.ATMOSVersion")?;
            w.write_bits(self.sample_rate.to_bits(), SMALL_FIELD_BITS, "sample_rate")
                .ctx("ATMOSFrame.SampleRate")?;
            w.write_bits(self.bit_depth.to_bits(), SMALL_FIELD_BITS, "bit_depth")
                .ctx("ATMOSFrame.BitDepth")?;
            w.write_bits(self.frame_rate.to_bits(), FRAME_RATE_BITS, "frame_rate")
                .ctx("ATMOSFrame.FrameRate")?;
            write_plex(
                &mut w,
                u64::from(self.max_rendered),
                PLEX_BASE_WIDTH,
                "ATMOSFrame.MaxRendered",
            )?;
            w.align_to_byte().ctx("ATMOSFrame.ByteAlign")?;
            write_plex(
                &mut w,
                self.elements.len() as u64,
                PLEX_BASE_WIDTH,
                "ATMOSFrame.SubElementCount",
            )?;
            debug_assert!(w.is_byte_aligned());
            fixed_part_bytes = w.bits_written() / BITS_PER_BYTE;
        }

        let mut offset = header_len + fixed_part_bytes;
        for e in &self.elements {
            let n = e.serialize_into(&mut buf[offset..need])?;
            offset += n;
        }
        debug_assert_eq!(offset, need);
        Ok(need)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        AudioDataDlc, AudioDescription, BedChannel, BedDefinition1, ChannelId, PanSubBlock,
    };
    extern crate alloc;
    use alloc::string::ToString;

    fn sample_frame() -> AtmosFrame<'static> {
        let bed = BedDefinition1::new(
            1,
            alloc::vec![BedChannel {
                channel_id: ChannelId::LeftScreen,
                audio_data_id: 10,
            }],
        );
        let mut pan_sub_blocks = alloc::vec![PanSubBlock {
            pan: Some(crate::PanInfo {
                pos_x: 0x8000,
                pos_y: 0x8000,
                pos_z: 0x8000,
                snap: false,
                zone_gains: None,
                spread_mode: crate::ObjectSpreadMode::Lowrez,
                spread: 0,
                decor_coef_prefix: crate::DecorCoefPrefix::NoDecorrelation,
                decor_coef: None,
            }),
        }];
        // FrameRate::Fps24 => 8 pan sub-blocks (Table 7); the remaining 7
        // repeat sub-block 0's pan info (PanInfoExists == 0).
        pan_sub_blocks.resize(8, PanSubBlock { pan: None });
        let obj =
            crate::ObjectDefinition1::new(2, 11, pan_sub_blocks, AudioDescription::none()).unwrap();
        let dlc = AudioDataDlc::new(10, &[0x11, 0x22, 0x33]).unwrap();
        let dlc2 = AudioDataDlc::new(11, &[0x44, 0x55]).unwrap();

        AtmosFrame::new(
            SampleRate::Hz48000,
            BitDepth::Bits24,
            FrameRate::Fps24, // 8 pan sub-blocks, matches obj above
            128,
            alloc::vec![
                AnyElement::BedDefinition1(bed),
                AnyElement::ObjectDefinition1(obj),
                AnyElement::AudioDataDlc(dlc),
                AnyElement::AudioDataDlc(dlc2),
            ],
        )
    }

    #[test]
    fn serialize_into_short_output_is_output_buffer_too_small() {
        let frame = sample_frame();
        let need = frame.serialized_len();
        let mut out = alloc::vec![0u8; need - 1];
        assert_eq!(
            frame.serialize_into(&mut out),
            Err(Error::OutputBufferTooSmall(
                broadcast_core::error::OutputBufferTooSmall::new(need, need - 1, "AtmosFrame")
            ))
        );
    }

    #[test]
    fn round_trips() {
        let frame = sample_frame();
        let bytes = frame.try_to_bytes().unwrap();
        let parsed = AtmosFrame::parse(&bytes).unwrap();
        assert_eq!(parsed, frame);
        assert_eq!(parsed.try_to_bytes().unwrap(), bytes);
    }

    #[test]
    fn empty_frame_round_trips() {
        let frame = AtmosFrame::new(
            SampleRate::Hz48000,
            BitDepth::Bits24,
            FrameRate::Fps24,
            0,
            Vec::new(),
        );
        let bytes = frame.try_to_bytes().unwrap();
        let parsed = AtmosFrame::parse(&bytes).unwrap();
        assert_eq!(parsed, frame);
    }

    #[test]
    fn wrong_top_level_element_id_is_rejected() {
        // A BedDefinition1's own header, standing in for a stream that
        // doesn't start with an ATMOS_FRAME element.
        let bed = BedDefinition1::new(0, Vec::new());
        let element = AnyElement::BedDefinition1(bed);
        let mut bytes = alloc::vec![0u8; element.serialized_len()];
        element.serialize_into(&mut bytes).unwrap();

        let err = AtmosFrame::parse(&bytes).unwrap_err();
        assert!(matches!(err, Error::UnexpectedElementId { .. }));
    }

    /// RD-W1 (audit issue #1114): nothing cross-checked an
    /// `ObjectDefinition1` sub-element's `pan_sub_blocks.len()` against the
    /// frame's own `frame_rate.num_pan_sub_blocks()` (`ObjectDefinition1`
    /// alone can't: it doesn't own `frame_rate`). Observed pre-fix:
    /// `serialize_into` returned `Ok`, producing bytes that
    /// `parse_with_frame_rate` (driven by the SAME frame's `FrameRate`) would
    /// walk the wrong number of pan-sub-block loop iterations against.
    #[test]
    fn rejects_pan_sub_block_count_mismatched_with_frame_rate() {
        let mut frame = sample_frame();
        // Fps96 needs 2 pan sub-blocks (Table 7); the object still has 8.
        frame.frame_rate = FrameRate::Fps96;
        let mut buf = alloc::vec![0u8; frame.serialized_len()];
        // `value` is the offending count (8), not an element index.
        assert!(matches!(
            frame.serialize_into(&mut buf),
            Err(Error::InvalidValue(broadcast_core::error::InvalidValue {
                value: 8,
                ..
            }))
        ));
    }

    /// Fuzz finding (CI): a reserved `FrameRate` with no `ObjectDefinition1`
    /// element parses, so it must serialize and round-trip too.
    #[test]
    fn reserved_frame_rate_without_object_definition_round_trips() {
        let mut frame = sample_frame();
        frame.elements.clear();
        frame.frame_rate = FrameRate::Reserved(13);
        let bytes = frame.try_to_bytes().unwrap();
        assert_eq!(AtmosFrame::parse(&bytes).unwrap(), frame);
    }

    #[test]
    fn mutating_max_rendered_changes_only_that_field_and_after() {
        let mut frame = sample_frame();
        let original = frame.try_to_bytes().unwrap();
        frame.max_rendered = 1; // still Plex(8)-direct, same width as 128
        let mutated = frame.try_to_bytes().unwrap();
        assert_ne!(original, mutated);
        // The fixed 16-bit prefix (ATMOSVersion/SampleRate/BitDepth/FrameRate)
        // is unaffected by changing MaxRendered.
        assert_eq!(&original[..3], &mutated[..3]); // ElementID+ElementSize+ATMOSVersion byte-ish prefix
    }

    /// §5.2.1: 8 + 2 + 2 + 4 fixed bits, then Plex(8) MaxRendered and Plex(8)
    /// SubElementCount; an empty frame is a 2-byte header plus 4 bytes.
    #[test]
    fn empty_frame_wire_len_is_hand_computed() {
        let frame = AtmosFrame::new(
            SampleRate::Hz48000,
            BitDepth::Bits24,
            FrameRate::Fps24,
            0,
            Vec::new(),
        );
        assert_eq!(frame.serialized_len(), 6);
        let mut buf = alloc::vec![0u8; 6];
        assert_eq!(frame.serialize_into(&mut buf).unwrap(), 6);
        assert_eq!(&buf, &[0x08, 0x04, 0x01, 0x10, 0x00, 0x00]);
    }

    #[test]
    fn trailing_bytes_after_the_sub_elements_report_the_exact_count() {
        let bytes = [0x08u8, 0x07, 0x01, 0x10, 0x00, 0x00, 0xAA, 0xBB, 0xCC];
        match AtmosFrame::parse(&bytes) {
            Err(Error::InvalidValue(iv)) => {
                assert_eq!(iv.field, "ATMOSFrame");
                assert_eq!(iv.value, 3);
            }
            other => panic!("expected a trailing-bytes InvalidValue, got {other:?}"),
        }
    }

    #[test]
    fn sample_rate_and_bit_depth_names_and_bits_are_pinned() {
        for (rate, bits, name, display) in [
            (SampleRate::Hz48000, 0u64, "48000 Hz", "48000 Hz"),
            (SampleRate::Hz96000, 1, "96000 Hz", "96000 Hz"),
            (SampleRate::Reserved(2), 2, "reserved", "reserved(0x02)"),
            (SampleRate::Reserved(3), 3, "reserved", "reserved(0x03)"),
        ] {
            assert_eq!(rate.to_bits(), bits);
            assert_eq!(SampleRate::from_bits(bits), rate);
            assert_eq!(rate.name(), name);
            assert_eq!(rate.to_string(), display);
        }
        for (depth, bits, name, display) in [
            (BitDepth::Bits24, 1u64, "24 bits", "24 bits"),
            (BitDepth::Reserved(0), 0, "reserved", "reserved(0x00)"),
            (BitDepth::Reserved(2), 2, "reserved", "reserved(0x02)"),
            (BitDepth::Reserved(3), 3, "reserved", "reserved(0x03)"),
        ] {
            assert_eq!(depth.to_bits(), bits);
            assert_eq!(BitDepth::from_bits(bits), depth);
            assert_eq!(depth.name(), name);
            assert_eq!(depth.to_string(), display);
        }
    }
}
