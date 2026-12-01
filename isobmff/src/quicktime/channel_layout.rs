//! The QuickTime audio channel layout atom (`chan`) — read and written.
//!
//! A full atom followed by a big-endian Core Audio `AudioChannelLayout`
//! structure: the layout tag, the channel bitmap, the number of channel
//! descriptions and that many 20-byte `AudioChannelDescription` records (label,
//! flags, three coordinates). It is an optional extension of a sound sample
//! description.
//!
//! Sources (private): the atom is the QuickTime File Format "Audio channel
//! layout atom", `private/specs-verified/apple/isobmff/qtff-2026-aperture-gmhd-wave-rawvideo.md`;
//! the structure, every label, bit, flag and layout tag, and the order of the
//! three coordinates are
//! `private/specs-verified/apple/isobmff/chan-audio-channel-layout.md` (atom
//! layout, Tables 1 to 4 and H1 to H7). That transcription states no byte order
//! for the floats beyond the atom being big-endian and does not state IEEE-754
//! binary32; the coordinates are read as big-endian binary32 and kept as their
//! bit pattern, so any value (a NaN included) comes back byte for byte.
//! Checked against real files: ffmpeg writes `chan` in a QuickTime AAC entry
//! (tag `0x0001_0000` with bitmap 63) and a QuickTime `sowt` mono entry (tag
//! `(100 << 16) | 1`, bitmap 0), both read the same by `MP4Box -diso`.
//!
//! A count that claims more descriptions than the atom holds is kept as stated
//! ([`AudioChannelLayoutAtom::declared_description_count`]) beside the
//! descriptions that are there, and the bytes after the last whole description
//! are kept as they were.

use alloc::vec::Vec;
use broadcast_core::len::{need_in, need_out};
use broadcast_core::wire::Reader;
use broadcast_core::{Parse, Serialize};

use super::channel_bits::{ChannelBitmap, ChannelFlags};
use super::channel_label::ChannelLabel;
use super::channel_tag::ChannelLayoutTag;
use crate::box_support::OpaqueBox;
use crate::box_types::{BOX_TYPE_SIZE, FULLBOX_EXTRA_SIZE};
use crate::error::{Error, Result};

/// Four-CC of the audio channel layout atom.
pub const CHAN: [u8; BOX_TYPE_SIZE] = *b"chan";

/// Width of each layout field.
const WORD: usize = core::mem::size_of::<u32>();
/// Offset of the flags after the version byte.
const FLAGS_OFFSET: usize = 1;
/// Offset of the layout tag.
const TAG_OFFSET: usize = FULLBOX_EXTRA_SIZE;
/// Offset of the channel bitmap.
const BITMAP_OFFSET: usize = TAG_OFFSET + WORD;
/// Offset of the description count.
const COUNT_OFFSET: usize = BITMAP_OFFSET + WORD;
/// Bytes of the fixed part.
const FIXED_LEN: usize = COUNT_OFFSET + WORD;
/// Coordinates in one description.
const COORDINATES: usize = 3;
/// Bytes of one channel description: label, flags, three coordinates.
const DESCRIPTION_LEN: usize = WORD * (2 + COORDINATES);
/// Offset of a description's flags.
const DESCRIPTION_FLAGS_OFFSET: usize = WORD;
/// Offset of a description's first coordinate.
const DESCRIPTION_COORDINATES_OFFSET: usize = 2 * WORD;
/// Shift of the layout family in a layout tag.
const FAMILY_SHIFT: u32 = u16::BITS;
/// The channel count in a layout tag's low half.
const COUNT_MASK: u32 = 0xFFFF;

/// One channel's description: its role and, when the role does not imply it,
/// its position.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct AudioChannelDescription {
    label: ChannelLabel,
    flags: ChannelFlags,
    coordinates: [f32; COORDINATES],
}

impl AudioChannelDescription {
    /// A description of one channel.
    #[must_use]
    pub const fn new(
        label: ChannelLabel,
        flags: ChannelFlags,
        coordinates: [f32; COORDINATES],
    ) -> Self {
        Self {
            label,
            flags,
            coordinates,
        }
    }

    /// `mChannelLabel`.
    #[must_use]
    pub const fn label(&self) -> ChannelLabel {
        self.label
    }

    /// `mChannelFlags`: how the coordinates read.
    #[must_use]
    pub const fn flags(&self) -> ChannelFlags {
        self.flags
    }

    /// `mCoordinates`: left/right, back/front and down/up, or azimuth,
    /// elevation and distance, as the flags state.
    #[must_use]
    pub const fn coordinates(&self) -> [f32; COORDINATES] {
        self.coordinates
    }

    fn parse(bytes: &[u8]) -> Result<Self> {
        let mut coordinates = [0.0_f32; COORDINATES];
        for (index, slot) in coordinates.iter_mut().enumerate() {
            *slot = f32::from_bits(
                Reader::at(bytes, DESCRIPTION_COORDINATES_OFFSET + index * WORD)
                    .u32("coordinate")?,
            );
        }
        Ok(Self {
            label: ChannelLabel::from_value(Reader::at(bytes, 0).u32("label")?),
            flags: ChannelFlags::from_bits(
                Reader::at(bytes, DESCRIPTION_FLAGS_OFFSET).u32("description_flags")?,
            ),
            coordinates,
        })
    }

    fn write(&self, out: &mut [u8]) {
        out[..WORD].copy_from_slice(&self.label.value().to_be_bytes());
        out[DESCRIPTION_FLAGS_OFFSET..DESCRIPTION_COORDINATES_OFFSET]
            .copy_from_slice(&self.flags.bits().to_be_bytes());
        for (index, coordinate) in self.coordinates.iter().enumerate() {
            let at = DESCRIPTION_COORDINATES_OFFSET + index * WORD;
            out[at..at + WORD].copy_from_slice(&coordinate.to_bits().to_be_bytes());
        }
    }
}

/// The QuickTime audio channel layout atom (`chan`).
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct AudioChannelLayoutAtom {
    version: u8,
    flags: u32,
    channel_layout_tag: ChannelLayoutTag,
    channel_bitmap: ChannelBitmap,
    declared_descriptions: u32,
    descriptions: Vec<AudioChannelDescription>,
    trailing: Vec<u8>,
}

impl AudioChannelLayoutAtom {
    /// A version-0 atom with `channel_layout_tag` and `channel_bitmap` and no
    /// descriptions.
    #[must_use]
    pub const fn new(channel_layout_tag: ChannelLayoutTag, channel_bitmap: ChannelBitmap) -> Self {
        Self {
            version: 0,
            flags: 0,
            channel_layout_tag,
            channel_bitmap,
            declared_descriptions: 0,
            descriptions: Vec::new(),
            trailing: Vec::new(),
        }
    }

    /// The atom with these channel descriptions, the count stating them.
    ///
    /// # Errors
    /// [`Error::InvalidInput`] when there are more than a count word holds.
    pub fn with_descriptions(mut self, descriptions: Vec<AudioChannelDescription>) -> Result<Self> {
        self.declared_descriptions = u32::try_from(descriptions.len())
            .map_err(|_| Error::InvalidInput("more channel descriptions than a count holds"))?;
        self.descriptions = descriptions;
        Ok(self)
    }

    /// The atom version.
    #[must_use]
    pub const fn version(&self) -> u8 {
        self.version
    }

    /// The atom flags.
    #[must_use]
    pub const fn flags(&self) -> u32 {
        self.flags
    }

    /// `mChannelLayoutTag`.
    #[must_use]
    pub const fn channel_layout_tag(&self) -> ChannelLayoutTag {
        self.channel_layout_tag
    }

    /// The layout family: the tag's high 16 bits.
    #[must_use]
    pub const fn layout_family(&self) -> u32 {
        self.channel_layout_tag.value() >> FAMILY_SHIFT
    }

    /// The channel count the tag's low 16 bits state.
    #[must_use]
    pub const fn tag_channel_count(&self) -> u32 {
        self.channel_layout_tag.value() & COUNT_MASK
    }

    /// `mChannelBitmap`: the channels present when the tag asks for the bitmap.
    #[must_use]
    pub const fn channel_bitmap(&self) -> ChannelBitmap {
        self.channel_bitmap
    }

    /// `mNumberChannelDescriptions` as the atom states it.
    #[must_use]
    pub const fn declared_description_count(&self) -> u32 {
        self.declared_descriptions
    }

    /// The channel descriptions the atom holds, in order.
    #[must_use]
    pub fn descriptions(&self) -> &[AudioChannelDescription] {
        &self.descriptions
    }

    /// Whether the atom states more descriptions than it holds.
    #[must_use]
    pub fn descriptions_truncated(&self) -> bool {
        usize::try_from(self.declared_descriptions)
            .map_or(true, |declared| declared > self.descriptions.len())
    }

    /// The bytes after the last whole description, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    /// The typed form of a sound entry child, when it is a `chan`.
    pub fn from_child(child: &OpaqueBox) -> Option<Result<Self>> {
        (child.box_type == CHAN).then(|| Self::parse(&child.data))
    }
}

impl<'a> Parse<'a> for AudioChannelLayoutAtom {
    type Error = Error;

    fn parse(body: &'a [u8]) -> Result<Self> {
        need_in(body, FIXED_LEN, "chan body")?;
        let declared_descriptions = Reader::at(body, COUNT_OFFSET).u32("declared_descriptions")?;
        let tail = &body[FIXED_LEN..];
        let held = usize::try_from(declared_descriptions)
            .map_or(tail.len() / DESCRIPTION_LEN, |declared| {
                declared.min(tail.len() / DESCRIPTION_LEN)
            });
        let descriptions = tail
            .chunks_exact(DESCRIPTION_LEN)
            .take(held)
            .map(AudioChannelDescription::parse)
            .collect::<Result<Vec<_>>>()?;
        Ok(Self {
            version: body[0],
            flags: Reader::at(body, FLAGS_OFFSET).u24("flags")?,
            channel_layout_tag: ChannelLayoutTag::from_value(
                Reader::at(body, TAG_OFFSET).u32("tag")?,
            ),
            channel_bitmap: ChannelBitmap::from_bits(
                Reader::at(body, BITMAP_OFFSET).u32("bitmap")?,
            ),
            declared_descriptions,
            descriptions,
            trailing: tail[held * DESCRIPTION_LEN..].to_vec(),
        })
    }
}

impl Serialize for AudioChannelLayoutAtom {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        FIXED_LEN + self.descriptions.len() * DESCRIPTION_LEN + self.trailing.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "AudioChannelLayoutAtom")?;
        let flags = broadcast_core::len::fit_u24(
            usize::try_from(self.flags).unwrap_or(usize::MAX),
            "chan.flags",
        )?;
        buf[0] = self.version;
        buf[FLAGS_OFFSET..TAG_OFFSET].copy_from_slice(&flags.to_be_bytes()[FLAGS_OFFSET..]);
        buf[TAG_OFFSET..BITMAP_OFFSET]
            .copy_from_slice(&self.channel_layout_tag.value().to_be_bytes());
        buf[BITMAP_OFFSET..COUNT_OFFSET].copy_from_slice(&self.channel_bitmap.bits().to_be_bytes());
        buf[COUNT_OFFSET..FIXED_LEN].copy_from_slice(&self.declared_descriptions.to_be_bytes());
        let mut at = FIXED_LEN;
        for description in &self.descriptions {
            description.write(&mut buf[at..at + DESCRIPTION_LEN]);
            at += DESCRIPTION_LEN;
        }
        buf[at..need].copy_from_slice(&self.trailing);
        Ok(need)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn description_bytes(label: u32, flags: u32, coordinates: [f32; 3]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&label.to_be_bytes());
        out.extend_from_slice(&flags.to_be_bytes());
        for coordinate in coordinates {
            out.extend_from_slice(&coordinate.to_bits().to_be_bytes());
        }
        out
    }

    fn atom_bytes(tag: u32, bitmap: u32, count: u32, tail: &[u8]) -> Vec<u8> {
        let mut out = vec![0, 0, 0, 0];
        out.extend_from_slice(&tag.to_be_bytes());
        out.extend_from_slice(&bitmap.to_be_bytes());
        out.extend_from_slice(&count.to_be_bytes());
        out.extend_from_slice(tail);
        out
    }

    #[test]
    fn the_ffmpeg_aac_chan_reads_and_round_trips() {
        // `MP4Box -diso`: `<ChannelLayoutInfoBox Size="24" Type="chan"
        // Version="0" Flags="0" ... layout="65536" bitmap="63">`.
        let body = [0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0x3F, 0, 0, 0, 0];
        let chan = AudioChannelLayoutAtom::parse(&body).unwrap();
        assert_eq!(
            chan.channel_layout_tag(),
            ChannelLayoutTag::UseChannelBitmap
        );
        assert_eq!(chan.channel_layout_tag().value(), 65_536);
        assert_eq!(chan.layout_family(), 1);
        assert_eq!(chan.tag_channel_count(), 0);
        assert_eq!(chan.channel_bitmap().bits(), 63);
        assert_eq!(chan.declared_description_count(), 0);
        assert!(chan.descriptions().is_empty());
        assert!(!chan.descriptions_truncated());
        assert_eq!(chan.try_to_bytes().unwrap(), body);
        assert!(AudioChannelLayoutAtom::parse(&body[..15]).is_err());
    }

    #[test]
    fn descriptions_read_in_label_flags_coordinate_order() {
        let mut tail = description_bytes(1, 1, [-1.0, 0.5, 2.0]);
        tail.extend(description_bytes(100, 2 | 4, [30.0, -15.0, 3.0]));
        let body = atom_bytes(0, 0, 2, &tail);
        let chan = AudioChannelLayoutAtom::parse(&body).unwrap();
        assert_eq!(
            chan.channel_layout_tag(),
            ChannelLayoutTag::UseChannelDescriptions
        );
        let [first, second] = chan.descriptions() else {
            panic!("two descriptions: {:?}", chan.descriptions());
        };
        assert_eq!(first.label(), ChannelLabel::Left);
        assert_eq!(first.flags(), ChannelFlags::RECTANGULAR_COORDINATES);
        assert_eq!(first.coordinates(), [-1.0, 0.5, 2.0]);
        assert_eq!(second.label(), ChannelLabel::UseCoordinates);
        assert_eq!(
            second.flags(),
            ChannelFlags::SPHERICAL_COORDINATES.union(ChannelFlags::METERS)
        );
        assert_eq!(second.coordinates(), [30.0, -15.0, 3.0]);
        assert!(chan.trailing().is_empty());
        assert_eq!(chan.try_to_bytes().unwrap(), body);
    }

    #[test]
    fn a_count_past_the_bytes_is_kept_and_reported() {
        let mut tail = description_bytes(2, 0, [0.0; 3]);
        tail.extend_from_slice(&[9; 7]);
        let body = atom_bytes(0, 0, 3, &tail);
        let chan = AudioChannelLayoutAtom::parse(&body).unwrap();
        assert_eq!(chan.declared_description_count(), 3);
        assert_eq!(chan.descriptions().len(), 1);
        assert!(chan.descriptions_truncated());
        assert_eq!(chan.trailing(), &[9; 7]);
        assert_eq!(chan.try_to_bytes().unwrap(), body);
    }

    #[test]
    fn bytes_after_a_zero_count_are_trailing() {
        let body = atom_bytes(0x0064_0001, 0, 0, &[1, 2, 3]);
        let chan = AudioChannelLayoutAtom::parse(&body).unwrap();
        assert!(chan.descriptions().is_empty());
        assert_eq!(chan.trailing(), &[1, 2, 3]);
        assert_eq!(chan.try_to_bytes().unwrap(), body);
    }

    #[test]
    fn an_unlisted_label_flag_bit_and_nan_coordinate_survive() {
        let tail = description_bytes(
            0xF000_0001,
            0x8000_0000 | 1,
            [f32::NAN, f32::INFINITY, -0.0],
        );
        let body = atom_bytes(0x1234_5678, 0xFFFF_FFFF, 1, &tail);
        let chan = AudioChannelLayoutAtom::parse(&body).unwrap();
        assert_eq!(
            chan.channel_layout_tag(),
            ChannelLayoutTag::Reserved(0x1234_5678)
        );
        assert_eq!(
            chan.descriptions()[0].label(),
            ChannelLabel::Reserved(0xF000_0001)
        );
        assert_eq!(chan.descriptions()[0].flags().undefined_bits(), 0x8000_0000);
        assert_eq!(
            chan.channel_bitmap().undefined_bits(),
            !ChannelBitmap::DEFINED
        );
        assert_eq!(chan.try_to_bytes().unwrap(), body);
    }

    #[test]
    fn built_descriptions_state_their_count() {
        let chan = AudioChannelLayoutAtom::new(
            ChannelLayoutTag::UseChannelDescriptions,
            ChannelBitmap::default(),
        )
        .with_descriptions(vec![AudioChannelDescription::new(
            ChannelLabel::Center,
            ChannelFlags::default(),
            [0.0; 3],
        )])
        .unwrap();
        assert_eq!(chan.declared_description_count(), 1);
        let reread = AudioChannelLayoutAtom::parse(&chan.try_to_bytes().unwrap()).unwrap();
        assert_eq!(reread, chan);
    }

    #[test]
    fn version_and_flags_are_kept() {
        let mut body = vec![1, 0, 0, 2];
        body.extend_from_slice(&((100u32 << 16) | 1).to_be_bytes());
        body.extend_from_slice(&[0; 4]);
        body.extend_from_slice(&1u32.to_be_bytes());
        body.extend_from_slice(&description_bytes(42, 0, [0.0; 3]));
        let chan = AudioChannelLayoutAtom::parse(&body).unwrap();
        assert_eq!(chan.version(), 1);
        assert_eq!(chan.flags(), 2);
        assert_eq!(chan.layout_family(), 100);
        assert_eq!(chan.tag_channel_count(), 1);
        assert_eq!(chan.descriptions()[0].label(), ChannelLabel::Mono);
        assert_eq!(chan.try_to_bytes().unwrap(), body);
    }
}
