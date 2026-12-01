//! DTS-UHD in ISO BMFF: the `dtsx` and `dtsy` sample entries and their `udts`
//! box.
//!
//! Source: `private/specs-verified/dts/isobmff/ts-103-491-dts-uhd-isobmff.md`
//! (ETSI TS 103 491 V1.2.1 Annex B: B.2.2.2 DTSUHDSampleEntry, Table B-1, and
//! B.2.2.3 DTSUHDSpecificBox, Tables B-2 to B-8). The entry is an
//! `AudioSampleEntry` (ISO/IEC 14496-12:2026 §12.2.3). `DTSExpansionBox`es
//! (B.2.2.3.3) are private boxes and are kept opaque, in wire order; the
//! `ByteAlign` bits are kept as read.

use alloc::vec::Vec;

use broadcast_core::bits::{BitReader, BitWriter};
use broadcast_core::len::need_out;
use broadcast_core::wire::{read_u32, take};
use broadcast_core::{Parse, Serialize};

use crate::box_support::{OpaqueBox, capture_children, put};
use crate::box_types::{BOX_HEADER_MIN_SIZE, BOX_TYPE_SIZE, box_len, parse_box, write_box_header};
use crate::codec_entry::{
    AudioCodecEntry, bit_error, codec_entry_parse, entry_child_impls, read_field, write_field,
};
use crate::error::{Error, Result};

/// `dtsx`: a DTS-UHD stream compatible with Decoder Profile 2.
pub const DTSX: [u8; BOX_TYPE_SIZE] = *b"dtsx";
/// `dtsy`: a DTS-UHD stream compatible with Decoder Profile 3.
pub const DTSY: [u8; BOX_TYPE_SIZE] = *b"dtsy";
/// `udts`, the DTS-UHD specific box.
pub const UDTS: [u8; BOX_TYPE_SIZE] = *b"udts";

const DECODER_PROFILE_CODE_BITS: u32 = 6;
const FRAME_DURATION_CODE_BITS: u32 = 2;
const MAX_PAYLOAD_CODE_BITS: u32 = 3;
const NUM_PRESENTATIONS_CODE_BITS: u32 = 5;
const BASE_SAMPLING_FREQUENCY_CODE_BITS: u32 = 1;
const SAMPLE_RATE_MOD_BITS: u32 = 2;
const REPRESENTATION_TYPE_BITS: u32 = 3;
const STREAM_INDEX_BITS: u32 = 3;
/// `DecoderProfile = DecoderProfileCode + 2`.
const DECODER_PROFILE_OFFSET: u8 = 2;
/// Table B-3: `FrameDuration = 512 << FrameDurationCode`.
const FRAME_DURATION_BASE: u32 = 512;
/// Table B-4: `MaxPayload = 2048 << MaxPayloadCode`, code 7 reserved.
const MAX_PAYLOAD_BASE: u32 = 2048;
const MAX_PAYLOAD_RESERVED: u8 = 7;
/// Table B-6.
const BASE_RATE_44_100: u32 = 44_100;
const BASE_RATE_48_000: u32 = 48_000;
/// `PresentationIDTag` is 16 bytes.
pub const PRESENTATION_ID_TAG_LEN: usize = 16;
/// The two packed bytes before `ChannelMask`.
const LEADING_FIELDS_LEN: usize = 2;
const REPRESENTATION_CHANNEL_MASK: u8 = 0;
const REPRESENTATION_2D_RENDERED: u8 = 1;
const REPRESENTATION_3D_RENDERED: u8 = 2;
const REPRESENTATION_BINAURAL: u8 = 3;
const REPRESENTATION_AMBISONIC: u8 = 4;
const REPRESENTATION_AUDIO_TRACKS: u8 = 5;
const REPRESENTATION_OBJECTS: u8 = 6;
const REPRESENTATION_MIXED: u8 = 7;

/// `RepresentationType` (Table B-8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum RepresentationType {
    /// 0: the channels `ChannelMask` describes.
    ChannelMask,
    /// 1: a layout rendered from 2D content of higher resolution.
    Rendered2d,
    /// 2: a layout rendered from 3D content of higher resolution.
    Rendered3d,
    /// 3: binaurally processed audio.
    Binaural,
    /// 4: an ambisonic representation.
    Ambisonic,
    /// 5: audio tracks with or without a mixing matrix.
    AudioTracks,
    /// 6: 3D objects.
    Objects,
    /// 7: a combination of objects, channels and sound fields.
    Mixed,
}

impl RepresentationType {
    /// The type a 3-bit code names.
    #[must_use]
    pub const fn from_code(code: u8) -> Self {
        match code {
            REPRESENTATION_CHANNEL_MASK => Self::ChannelMask,
            REPRESENTATION_2D_RENDERED => Self::Rendered2d,
            REPRESENTATION_3D_RENDERED => Self::Rendered3d,
            REPRESENTATION_BINAURAL => Self::Binaural,
            REPRESENTATION_AMBISONIC => Self::Ambisonic,
            REPRESENTATION_AUDIO_TRACKS => Self::AudioTracks,
            REPRESENTATION_OBJECTS => Self::Objects,
            _ => Self::Mixed,
        }
    }

    /// The 3-bit code.
    #[must_use]
    pub const fn code(self) -> u8 {
        match self {
            Self::ChannelMask => REPRESENTATION_CHANNEL_MASK,
            Self::Rendered2d => REPRESENTATION_2D_RENDERED,
            Self::Rendered3d => REPRESENTATION_3D_RENDERED,
            Self::Binaural => REPRESENTATION_BINAURAL,
            Self::Ambisonic => REPRESENTATION_AMBISONIC,
            Self::AudioTracks => REPRESENTATION_AUDIO_TRACKS,
            Self::Objects => REPRESENTATION_OBJECTS,
            Self::Mixed => REPRESENTATION_MIXED,
        }
    }

    /// A short name for the type.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::ChannelMask => "channel mask",
            Self::Rendered2d => "rendered 2D",
            Self::Rendered3d => "rendered 3D",
            Self::Binaural => "binaural",
            Self::Ambisonic => "ambisonic",
            Self::AudioTracks => "audio tracks",
            Self::Objects => "3D objects",
            Self::Mixed => "objects, channels and sound fields",
        }
    }
}

broadcast_core::impl_spec_display!(RepresentationType);

/// `udts`, the DTS-UHD specific box.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct DtsUhdSpecificBox {
    decoder_profile_code: u8,
    frame_duration_code: u8,
    max_payload_code: u8,
    num_presentations_code: u8,
    channel_mask: u32,
    base_sampling_frequency_code: u8,
    sample_rate_mod: u8,
    representation_type: RepresentationType,
    stream_index: u8,
    expansion_box_present: bool,
    id_tag_present: Vec<bool>,
    byte_align: u8,
    presentation_id_tags: Vec<[u8; PRESENTATION_ID_TAG_LEN]>,
    expansion_boxes: Vec<OpaqueBox>,
    trailing: Vec<u8>,
}

impl DtsUhdSpecificBox {
    /// A box for one presentation with no ID tag and no expansion boxes.
    #[must_use]
    pub fn new(
        decoder_profile_code: u8,
        frame_duration_code: u8,
        max_payload_code: u8,
        channel_mask: u32,
        base_sampling_frequency_code: u8,
        sample_rate_mod: u8,
        representation_type: RepresentationType,
    ) -> Self {
        Self {
            decoder_profile_code,
            frame_duration_code,
            max_payload_code,
            num_presentations_code: 0,
            channel_mask,
            base_sampling_frequency_code,
            sample_rate_mod,
            representation_type,
            stream_index: 0,
            expansion_box_present: false,
            id_tag_present: alloc::vec![false],
            byte_align: 0,
            presentation_id_tags: Vec::new(),
            expansion_boxes: Vec::new(),
            trailing: Vec::new(),
        }
    }

    /// `DecoderProfileCode`.
    #[must_use]
    pub const fn decoder_profile_code(&self) -> u8 {
        self.decoder_profile_code
    }

    /// `DecoderProfile`, `DecoderProfileCode + 2`.
    #[must_use]
    pub const fn decoder_profile(&self) -> u8 {
        self.decoder_profile_code + DECODER_PROFILE_OFFSET
    }

    /// `FrameDurationCode`.
    #[must_use]
    pub const fn frame_duration_code(&self) -> u8 {
        self.frame_duration_code
    }

    /// `FrameDuration` in sample periods (Table B-3).
    #[must_use]
    pub const fn frame_duration(&self) -> u32 {
        FRAME_DURATION_BASE << self.frame_duration_code
    }

    /// `MaxPayloadCode`.
    #[must_use]
    pub const fn max_payload_code(&self) -> u8 {
        self.max_payload_code
    }

    /// `MaxPayload` in bytes (Table B-4); `None` for the reserved code.
    #[must_use]
    pub const fn max_payload(&self) -> Option<u32> {
        if self.max_payload_code == MAX_PAYLOAD_RESERVED {
            None
        } else {
            Some(MAX_PAYLOAD_BASE << self.max_payload_code)
        }
    }

    /// `NumPresentationsCode`.
    #[must_use]
    pub const fn num_presentations_code(&self) -> u8 {
        self.num_presentations_code
    }

    /// `NumPresentations`, `NumPresentationsCode + 1`.
    #[must_use]
    pub const fn num_presentations(&self) -> usize {
        self.num_presentations_code as usize + 1
    }

    /// `ChannelMask` (Table B-5).
    #[must_use]
    pub const fn channel_mask(&self) -> u32 {
        self.channel_mask
    }

    /// `BaseSamplingFrequencyCode`.
    #[must_use]
    pub const fn base_sampling_frequency_code(&self) -> u8 {
        self.base_sampling_frequency_code
    }

    /// The base sampling frequency in hertz (Table B-6).
    #[must_use]
    pub const fn base_sampling_frequency(&self) -> u32 {
        if self.base_sampling_frequency_code == 0 {
            BASE_RATE_44_100
        } else {
            BASE_RATE_48_000
        }
    }

    /// `SampleRateMod`.
    #[must_use]
    pub const fn sample_rate_mod(&self) -> u8 {
        self.sample_rate_mod
    }

    /// The coded sampling frequency: the base multiplied by
    /// `2^SampleRateMod` (Table B-7).
    #[must_use]
    pub const fn sampling_frequency(&self) -> u32 {
        self.base_sampling_frequency() << self.sample_rate_mod
    }

    /// `RepresentationType`.
    #[must_use]
    pub const fn representation_type(&self) -> RepresentationType {
        self.representation_type
    }

    /// `StreamIndex`.
    #[must_use]
    pub const fn stream_index(&self) -> u8 {
        self.stream_index
    }

    /// `ExpansionBoxPresent`.
    #[must_use]
    pub const fn expansion_box_present(&self) -> bool {
        self.expansion_box_present
    }

    /// `IDTagPresent[]`, one flag per presentation.
    #[must_use]
    pub fn id_tag_present(&self) -> &[bool] {
        &self.id_tag_present
    }

    /// The `ByteAlign` bits as read.
    #[must_use]
    pub const fn byte_align(&self) -> u8 {
        self.byte_align
    }

    /// `PresentationIDTag`s, one per set `IDTagPresent` flag, in order.
    #[must_use]
    pub fn presentation_id_tags(&self) -> &[[u8; PRESENTATION_ID_TAG_LEN]] {
        &self.presentation_id_tags
    }

    /// The `DTSExpansionBox`es, kept opaque.
    #[must_use]
    pub fn expansion_boxes(&self) -> &[OpaqueBox] {
        &self.expansion_boxes
    }

    /// Bytes after the last field or expansion box, kept as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    fn packed_bits(&self) -> usize {
        let fixed = BASE_SAMPLING_FREQUENCY_CODE_BITS
            + SAMPLE_RATE_MOD_BITS
            + REPRESENTATION_TYPE_BITS
            + STREAM_INDEX_BITS
            + 1;
        usize::try_from(fixed).unwrap_or(usize::MAX) + self.id_tag_present.len()
    }

    fn packed_len(&self) -> usize {
        self.packed_bits()
            .div_ceil(usize::try_from(u8::BITS).unwrap_or(usize::MAX))
    }

    fn body_len(&self) -> usize {
        LEADING_FIELDS_LEN
            + core::mem::size_of::<u32>()
            + self.packed_len()
            + self.presentation_id_tags.len() * PRESENTATION_ID_TAG_LEN
            + self
                .expansion_boxes
                .iter()
                .map(Serialize::serialized_len)
                .sum::<usize>()
            + self.trailing.len()
    }
}

impl<'a> Parse<'a> for DtsUhdSpecificBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "udts";
        let item = parse_box(bytes)?.0;
        if item.four_cc() != UDTS {
            return Err(Error::UnexpectedBox { expected: what });
        }
        let body = item.body;
        let mut c = 0usize;
        let mut lead = BitReader::new(take(body, &mut c, LEADING_FIELDS_LEN, what)?);
        let decoder_profile_code = narrow(read_field(&mut lead, DECODER_PROFILE_CODE_BITS, what)?)?;
        let frame_duration_code = narrow(read_field(&mut lead, FRAME_DURATION_CODE_BITS, what)?)?;
        let max_payload_code = narrow(read_field(&mut lead, MAX_PAYLOAD_CODE_BITS, what)?)?;
        let num_presentations_code =
            narrow(read_field(&mut lead, NUM_PRESENTATIONS_CODE_BITS, what)?)?;
        let channel_mask = read_u32(body, &mut c, what)?;
        let mut reader = BitReader::new(body.get(c..).unwrap_or_default());
        let base_sampling_frequency_code = narrow(read_field(
            &mut reader,
            BASE_SAMPLING_FREQUENCY_CODE_BITS,
            what,
        )?)?;
        let sample_rate_mod = narrow(read_field(&mut reader, SAMPLE_RATE_MOD_BITS, what)?)?;
        let representation_type = RepresentationType::from_code(narrow(read_field(
            &mut reader,
            REPRESENTATION_TYPE_BITS,
            what,
        )?)?);
        let stream_index = narrow(read_field(&mut reader, STREAM_INDEX_BITS, what)?)?;
        let expansion_box_present = reader
            .read_bool("expansion_box_present")
            .map_err(bit_error(what))?;
        let presentations = usize::from(num_presentations_code) + 1;
        let mut id_tag_present = Vec::with_capacity(presentations);
        for _ in 0..presentations {
            id_tag_present.push(reader.read_bool(what).map_err(bit_error(what))?);
        }
        let pad = u32::try_from(reader.bits_read() % usize::try_from(u8::BITS).unwrap_or(1))
            .map_err(|_| Error::InvalidInput(what))?;
        let pad_bits = (u8::BITS - pad) % u8::BITS;
        let byte_align = narrow(read_field(&mut reader, pad_bits, what)?)?;
        c += reader.bits_read() / usize::try_from(u8::BITS).unwrap_or(1);
        let mut presentation_id_tags = Vec::new();
        for _ in id_tag_present.iter().filter(|set| **set) {
            let mut tag = [0u8; PRESENTATION_ID_TAG_LEN];
            tag.copy_from_slice(take(body, &mut c, PRESENTATION_ID_TAG_LEN, what)?);
            presentation_id_tags.push(tag);
        }
        let rest = body.get(c..).unwrap_or_default();
        let (expansion_boxes, trailing) = if expansion_box_present {
            capture_children(rest).into_parts()
        } else {
            (Vec::new(), rest.to_vec())
        };
        Ok(Self {
            decoder_profile_code,
            frame_duration_code,
            max_payload_code,
            num_presentations_code,
            channel_mask,
            base_sampling_frequency_code,
            sample_rate_mod,
            representation_type,
            stream_index,
            expansion_box_present,
            id_tag_present,
            byte_align,
            presentation_id_tags,
            expansion_boxes,
            trailing,
        })
    }
}

fn narrow(value: u32) -> Result<u8> {
    u8::try_from(value).map_err(|_| Error::InvalidInput("udts field"))
}

impl Serialize for DtsUhdSpecificBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + self.body_len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let what = "udts";
        if self.id_tag_present.len() != self.num_presentations()
            || self.id_tag_present.iter().filter(|set| **set).count()
                != self.presentation_id_tags.len()
        {
            return Err(Error::InvalidInput(
                "udts presentation flags disagree with NumPresentations or the tags",
            ));
        }
        let need = self.serialized_len();
        need_out(buf, need, "DtsUhdSpecificBox")?;
        let mut c = write_box_header(buf, &UDTS, need)?;
        let mut lead = [0u8; LEADING_FIELDS_LEN];
        let mut writer = BitWriter::new(&mut lead);
        for (value, bits) in [
            (self.decoder_profile_code, DECODER_PROFILE_CODE_BITS),
            (self.frame_duration_code, FRAME_DURATION_CODE_BITS),
            (self.max_payload_code, MAX_PAYLOAD_CODE_BITS),
            (self.num_presentations_code, NUM_PRESENTATIONS_CODE_BITS),
        ] {
            write_field(&mut writer, u32::from(value), bits, what)?;
        }
        put(buf, &mut c, &lead);
        put(buf, &mut c, &self.channel_mask.to_be_bytes());
        let mut packed = alloc::vec![0u8; self.packed_len()];
        let mut writer = BitWriter::new(&mut packed);
        for (value, bits) in [
            (
                self.base_sampling_frequency_code,
                BASE_SAMPLING_FREQUENCY_CODE_BITS,
            ),
            (self.sample_rate_mod, SAMPLE_RATE_MOD_BITS),
            (self.representation_type.code(), REPRESENTATION_TYPE_BITS),
            (self.stream_index, STREAM_INDEX_BITS),
        ] {
            write_field(&mut writer, u32::from(value), bits, what)?;
        }
        writer
            .write_bool(self.expansion_box_present, "expansion_box_present")
            .map_err(bit_error(what))?;
        for &flag in &self.id_tag_present {
            writer.write_bool(flag, "flag").map_err(bit_error(what))?;
        }
        let pad = u32::try_from(self.packed_bits() % usize::try_from(u8::BITS).unwrap_or(1))
            .map_err(|_| Error::InvalidInput(what))?;
        write_field(
            &mut writer,
            u32::from(self.byte_align),
            (u8::BITS - pad) % u8::BITS,
            what,
        )?;
        put(buf, &mut c, &packed);
        for tag in &self.presentation_id_tags {
            put(buf, &mut c, tag);
        }
        for expansion in &self.expansion_boxes {
            c += expansion.serialize_into(&mut buf[c..])?;
        }
        put(buf, &mut c, &self.trailing);
        Ok(c)
    }
}

/// One child of a `dtsx`/`dtsy` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum DtsUhdChild {
    /// `udts`.
    Specific(DtsUhdSpecificBox),
    /// Any other child, kept as read.
    Other(OpaqueBox),
}

entry_child_impls!(DtsUhdChild {
    Specific(DtsUhdSpecificBox) = UDTS, "udts";
});
broadcast_core::impl_spec_display!(DtsUhdChild);

/// The `dtsx`/`dtsy` sample entry.
pub type DtsUhdSampleEntry = AudioCodecEntry<DtsUhdChild>;

codec_entry_parse!(AudioCodecEntry, DtsUhdChild, [DTSX, DTSY], "dtsx/dtsy");

impl AudioCodecEntry<DtsUhdChild> {
    /// The `udts` child.
    #[must_use]
    pub fn specific(&self) -> Option<&DtsUhdSpecificBox> {
        self.children().iter().find_map(|c| match c {
            DtsUhdChild::Specific(b) => Some(b),
            DtsUhdChild::Other(_) => None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_two_presentation_box_with_a_tag_and_an_expansion_round_trips() {
        let mut body = alloc::vec![0b0000_0101, 0b0010_0001];
        body.extend_from_slice(&0x0000_0006u32.to_be_bytes());
        body.extend_from_slice(&[0x80, 0x60]);
        body.extend_from_slice(&[0x11; PRESENTATION_ID_TAG_LEN]);
        body.extend_from_slice(&[0, 0, 0, 9, b'x', b'p', b'n', b'd', 7]);
        let mut bytes = alloc::vec![0, 0, 0, 0, b'u', b'd', b't', b's'];
        bytes.extend_from_slice(&body);
        bytes[3] = u8::try_from(bytes.len()).unwrap();
        let udts = DtsUhdSpecificBox::parse(&bytes).unwrap();
        assert_eq!(udts.decoder_profile(), 3);
        assert_eq!(udts.frame_duration(), 1024);
        assert_eq!(udts.max_payload(), Some(4096));
        assert_eq!(udts.num_presentations(), 2);
        assert_eq!(udts.sampling_frequency(), 48_000);
        assert_eq!(udts.representation_type(), RepresentationType::ChannelMask);
        assert!(udts.expansion_box_present());
        assert_eq!(udts.id_tag_present(), &[true, false]);
        assert_eq!(udts.byte_align(), 0);
        assert_eq!(udts.presentation_id_tags().len(), 1);
        assert_eq!(udts.expansion_boxes().len(), 1);
        assert_eq!(udts.try_to_bytes().unwrap(), bytes);
    }
}
