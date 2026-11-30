//! The QuickTime audio channel layout atom (`chan`) — read and written.
//!
//! A full atom followed by a big-endian Core Audio `AudioChannelLayout`
//! structure, an optional extension of a sound sample description.
//!
//! Sources (private): the atom is the QuickTime File Format "Audio channel
//! layout atom", `private/specs-verified/apple/isobmff/qtff-2026-aperture-gmhd-wave-rawvideo.md`;
//! the layout's first three 32-bit fields (the layout tag, then two words this
//! crate names after their place in Apple's ALAC magic cookie description,
//! `channelLayoutTag`, `reserved1`, `reserved2`) and the tag encoding
//! `(family << 16) | channel count` are from
//! `private/specs/mp4-registered/apple/alac_ALACMagicCookieDescription.txt`,
//! "ALACChannelLayoutInfo". No held document gives the layout of the
//! channel descriptions that may follow, so they are carried verbatim.
//! Checked against real files: ffmpeg writes `chan` in a QuickTime AAC entry
//! (tag `0x0001_0000` with bitmap 63) and a QuickTime `sowt` mono entry (tag
//! `(100 << 16) | 1`, bitmap 0), both read the same by `MP4Box -diso`.

use alloc::vec::Vec;
use broadcast_core::len::{need_in, need_out};
use broadcast_core::wire::{u24_at, u32_at};
use broadcast_core::{Parse, Serialize};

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
/// Offset of the first word after the tag.
const RESERVED1_OFFSET: usize = TAG_OFFSET + WORD;
/// Offset of the second word after the tag.
const RESERVED2_OFFSET: usize = RESERVED1_OFFSET + WORD;
/// Bytes of the fixed part.
const FIXED_LEN: usize = RESERVED2_OFFSET + WORD;
/// Shift of the layout family in a layout tag.
const FAMILY_SHIFT: u32 = u16::BITS;
/// The channel count in a layout tag's low half.
const COUNT_MASK: u32 = 0xFFFF;

/// The QuickTime audio channel layout atom (`chan`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct AudioChannelLayoutAtom {
    version: u8,
    flags: u32,
    channel_layout_tag: u32,
    reserved1: u32,
    reserved2: u32,
    descriptions: Vec<u8>,
}

impl AudioChannelLayoutAtom {
    /// A version-0 atom with `channel_layout_tag` and the two following words.
    #[must_use]
    pub const fn new(channel_layout_tag: u32, reserved1: u32, reserved2: u32) -> Self {
        Self {
            version: 0,
            flags: 0,
            channel_layout_tag,
            reserved1,
            reserved2,
            descriptions: Vec::new(),
        }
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

    /// `channelLayoutTag`.
    #[must_use]
    pub const fn channel_layout_tag(&self) -> u32 {
        self.channel_layout_tag
    }

    /// The layout family: the tag's high 16 bits.
    #[must_use]
    pub const fn layout_family(&self) -> u32 {
        self.channel_layout_tag >> FAMILY_SHIFT
    }

    /// The channel count the tag's low 16 bits state.
    #[must_use]
    pub const fn tag_channel_count(&self) -> u32 {
        self.channel_layout_tag & COUNT_MASK
    }

    /// The word after the tag (`reserved1` in the ALAC description).
    #[must_use]
    pub const fn reserved1(&self) -> u32 {
        self.reserved1
    }

    /// The second word after the tag (`reserved2` in the ALAC description).
    #[must_use]
    pub const fn reserved2(&self) -> u32 {
        self.reserved2
    }

    /// Bytes after the fixed part (channel descriptions), verbatim.
    #[must_use]
    pub fn descriptions(&self) -> &[u8] {
        &self.descriptions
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
        Ok(Self {
            version: body[0],
            flags: u24_at(body, FLAGS_OFFSET),
            channel_layout_tag: u32_at(body, TAG_OFFSET),
            reserved1: u32_at(body, RESERVED1_OFFSET),
            reserved2: u32_at(body, RESERVED2_OFFSET),
            descriptions: body[FIXED_LEN..].to_vec(),
        })
    }
}

impl Serialize for AudioChannelLayoutAtom {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        FIXED_LEN + self.descriptions.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need)?;
        let flags = broadcast_core::len::fit_u24(
            usize::try_from(self.flags).unwrap_or(usize::MAX),
            "chan.flags",
        )?;
        buf[0] = self.version;
        buf[FLAGS_OFFSET..TAG_OFFSET].copy_from_slice(&flags.to_be_bytes()[FLAGS_OFFSET..]);
        buf[TAG_OFFSET..RESERVED1_OFFSET].copy_from_slice(&self.channel_layout_tag.to_be_bytes());
        buf[RESERVED1_OFFSET..RESERVED2_OFFSET].copy_from_slice(&self.reserved1.to_be_bytes());
        buf[RESERVED2_OFFSET..FIXED_LEN].copy_from_slice(&self.reserved2.to_be_bytes());
        buf[FIXED_LEN..need].copy_from_slice(&self.descriptions);
        Ok(need)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn the_ffmpeg_aac_chan_reads_and_round_trips() {
        // `MP4Box -diso`: `<ChannelLayoutInfoBox Size="24" Type="chan"
        // Version="0" Flags="0" ... layout="65536" bitmap="63">`.
        let body = [0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0x3F, 0, 0, 0, 0];
        let chan = AudioChannelLayoutAtom::parse(&body).unwrap();
        assert_eq!(chan.channel_layout_tag(), 65_536);
        assert_eq!(chan.layout_family(), 1);
        assert_eq!(chan.tag_channel_count(), 0);
        assert_eq!(chan.reserved1(), 63);
        assert_eq!(chan.reserved2(), 0);
        assert_eq!(chan.try_to_bytes().unwrap(), body);
        assert!(AudioChannelLayoutAtom::parse(&body[..15]).is_err());
    }

    #[test]
    fn descriptions_and_flags_are_kept() {
        let mut body = vec![1, 0, 0, 2];
        body.extend_from_slice(&((100u32 << 16) | 1).to_be_bytes());
        body.extend_from_slice(&[0; 4]);
        body.extend_from_slice(&1u32.to_be_bytes());
        body.extend_from_slice(&[9; 20]);
        let chan = AudioChannelLayoutAtom::parse(&body).unwrap();
        assert_eq!(chan.version(), 1);
        assert_eq!(chan.flags(), 2);
        assert_eq!(chan.layout_family(), 100);
        assert_eq!(chan.tag_channel_count(), 1);
        assert_eq!(chan.descriptions().len(), 20);
        assert_eq!(chan.try_to_bytes().unwrap(), body);
    }
}
