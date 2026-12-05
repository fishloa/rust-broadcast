//! Generic visual, audio and metadata sample entries whose only codec-specific
//! part is the set of child boxes they type.
//!
//! The fixed parts are the `VisualSampleEntry` (ISO/IEC 14496-12:2026
//! §12.1.3), `AudioSampleEntry` (§12.2.3, with QuickTime's sound description
//! extensions as the crate's shared audio helpers read them) and the plain
//! `SampleEntry` that `MetaDataSampleEntry` extends (§8.5.2.2, §12.3.3). Each
//! codec module supplies a child enum implementing [`EntryChild`]; every child
//! is kept in wire order and bytes after the last complete child are kept
//! verbatim, so a real entry round-trips byte for byte.

use alloc::vec::Vec;

use broadcast_core::Serialize;
use broadcast_core::len::need_out;
use broadcast_core::wire::Reader;

use crate::box_support::{OpaqueBox, capture_children, put};
use crate::box_types::{BOX_HEADER_MIN_SIZE, BOX_TYPE_SIZE, box_len, parse_box, write_box_header};
use crate::error::{Error, Result};
use crate::init_segment::{
    AUDIO_SAMPLE_ENTRY_RESERVED_LEN, AudioSampleEntryFields, parse_audio_sample_entry,
    serialize_audio_sample_entry,
};
use crate::quicktime::QuickTimeSound;
use crate::sample_entries::{SAMPLE_ENTRY_RESERVED_LEN, VisualSampleEntryFields};

/// The plain `SampleEntry` fixed part: `reserved[6]` and
/// `data_reference_index`.
const SAMPLE_ENTRY_FIXED_LEN: usize = SAMPLE_ENTRY_RESERVED_LEN + core::mem::size_of::<u16>();
/// `data_reference_index` naming the file itself.
const DATA_REFERENCE_INDEX_SELF: u16 = 1;

pub(crate) mod sealed {
    pub trait Sealed {}
}

/// A codec's typed view of one sample entry child.
///
/// Sealed: the child enums this crate declares are the only implementors.
pub trait EntryChild: Serialize<Error = Error> + Sized + sealed::Sealed {
    /// Type `child` when it is a box this codec models and it writes back to
    /// its own bytes; keep it opaque otherwise (a `largesize` or `size == 0`
    /// child always stays opaque, so its header form survives).
    fn from_opaque(child: OpaqueBox) -> Self;
}

fn read_children<C: EntryChild>(region: &[u8]) -> (Vec<C>, Vec<u8>) {
    let (boxes, trailing) = capture_children(region).into_parts();
    (boxes.into_iter().map(C::from_opaque).collect(), trailing)
}

fn children_len<C: EntryChild>(children: &[C]) -> usize {
    children.iter().map(Serialize::serialized_len).sum()
}

fn write_children<C: EntryChild>(buf: &mut [u8], c: &mut usize, children: &[C]) -> Result<()> {
    for child in children {
        *c += child.serialize_into(&mut buf[*c..])?;
    }
    Ok(())
}

fn check_fourcc(
    bytes: &[u8],
    accepted: &[[u8; BOX_TYPE_SIZE]],
    what: &'static str,
) -> Result<[u8; BOX_TYPE_SIZE]> {
    let fourcc = parse_box(bytes)?.0.four_cc();
    if accepted.contains(&fourcc) {
        Ok(fourcc)
    } else {
        Err(Error::UnexpectedBox { expected: what })
    }
}

/// A visual sample entry with codec-typed children.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct VisualCodecEntry<C> {
    fourcc: [u8; BOX_TYPE_SIZE],
    visual: VisualSampleEntryFields,
    children: Vec<C>,
}

impl<C: EntryChild> VisualCodecEntry<C> {
    /// An entry of type `fourcc` from its fixed fields and children.
    #[must_use]
    pub fn new(
        fourcc: [u8; BOX_TYPE_SIZE],
        visual: VisualSampleEntryFields,
        children: Vec<C>,
    ) -> Self {
        Self {
            fourcc,
            visual,
            children,
        }
    }

    /// The entry's four-CC.
    #[must_use]
    pub const fn fourcc(&self) -> [u8; BOX_TYPE_SIZE] {
        self.fourcc
    }

    /// The fixed visual sample entry fields; their `trailing` holds the bytes
    /// after the last complete child.
    #[must_use]
    pub const fn visual(&self) -> &VisualSampleEntryFields {
        &self.visual
    }

    /// The children, in wire order.
    #[must_use]
    pub fn children(&self) -> &[C] {
        &self.children
    }

    pub(crate) fn parse_accepting(
        bytes: &[u8],
        accepted: &[[u8; BOX_TYPE_SIZE]],
        what: &'static str,
    ) -> Result<Self> {
        let fourcc = check_fourcc(bytes, accepted, what)?;
        let mut visual = VisualSampleEntryFields::parse_body(bytes, what)?;
        let region = VisualSampleEntryFields::children_region(bytes, what)?;
        let (children, trailing) = read_children(region);
        visual.trailing = trailing.into_boxed_slice();
        Ok(Self {
            fourcc,
            visual,
            children,
        })
    }
}

impl<C: EntryChild> Serialize for VisualCodecEntry<C> {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(
            BOX_HEADER_MIN_SIZE
                + VisualSampleEntryFields::serialized_len()
                + children_len(&self.children)
                + self.visual.trailing.len(),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "VisualCodecEntry")?;
        let mut c = write_box_header(buf, &self.fourcc, need)?;
        c += self.visual.serialize_body_into(&mut buf[c..])?;
        write_children(buf, &mut c, &self.children)?;
        put(buf, &mut c, &self.visual.trailing);
        Ok(c)
    }
}

/// An audio sample entry with codec-typed children.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct AudioCodecEntry<C> {
    fourcc: [u8; BOX_TYPE_SIZE],
    reserved: [u8; SAMPLE_ENTRY_RESERVED_LEN],
    entry_version: u16,
    reserved_1: [u8; AUDIO_SAMPLE_ENTRY_RESERVED_LEN],
    data_reference_index: u16,
    channelcount: u16,
    samplesize: u16,
    compression_id_and_packet_size: [u8; core::mem::size_of::<u32>()],
    samplerate: u32,
    quicktime: Option<QuickTimeSound>,
    children: Vec<C>,
    trailing: Vec<u8>,
}

impl<C: EntryChild> AudioCodecEntry<C> {
    /// A version 0 entry of type `fourcc` naming the file's own data, with
    /// `samplerate` written as the codec defines that 32-bit field.
    #[must_use]
    pub fn new(
        fourcc: [u8; BOX_TYPE_SIZE],
        channelcount: u16,
        samplesize: u16,
        samplerate: u32,
        children: Vec<C>,
    ) -> Self {
        Self {
            fourcc,
            reserved: [0; SAMPLE_ENTRY_RESERVED_LEN],
            entry_version: 0,
            reserved_1: [0; AUDIO_SAMPLE_ENTRY_RESERVED_LEN],
            data_reference_index: DATA_REFERENCE_INDEX_SELF,
            channelcount,
            samplesize,
            compression_id_and_packet_size: [0; core::mem::size_of::<u32>()],
            samplerate,
            quicktime: None,
            children,
            trailing: Vec::new(),
        }
    }

    /// The entry's four-CC.
    #[must_use]
    pub const fn fourcc(&self) -> [u8; BOX_TYPE_SIZE] {
        self.fourcc
    }

    /// The SampleEntry `reserved[6]` bytes.
    #[must_use]
    pub const fn reserved(&self) -> [u8; SAMPLE_ENTRY_RESERVED_LEN] {
        self.reserved
    }

    /// `entry_version`, or a QuickTime sound description's version.
    #[must_use]
    pub const fn entry_version(&self) -> u16 {
        self.entry_version
    }

    /// The six bytes after `entry_version`.
    #[must_use]
    pub const fn reserved_1(&self) -> [u8; AUDIO_SAMPLE_ENTRY_RESERVED_LEN] {
        self.reserved_1
    }

    /// `data_reference_index`.
    #[must_use]
    pub const fn data_reference_index(&self) -> u16 {
        self.data_reference_index
    }

    /// `channelcount`.
    #[must_use]
    pub const fn channelcount(&self) -> u16 {
        self.channelcount
    }

    /// `samplesize`.
    #[must_use]
    pub const fn samplesize(&self) -> u16 {
        self.samplesize
    }

    /// `pre_defined` + `reserved`, or QuickTime's `compression_ID` +
    /// `packet_size`.
    #[must_use]
    pub const fn compression_id_and_packet_size(&self) -> [u8; core::mem::size_of::<u32>()] {
        self.compression_id_and_packet_size
    }

    /// The 32-bit `samplerate` field as read (16.16 in a plain
    /// `AudioSampleEntry`; a codec may define it otherwise).
    #[must_use]
    pub const fn samplerate(&self) -> u32 {
        self.samplerate
    }

    /// The QuickTime version 1/2 sound description extension.
    #[must_use]
    pub const fn quicktime(&self) -> Option<&QuickTimeSound> {
        self.quicktime.as_ref()
    }

    /// Bytes of the fixed part before the children: the ISO audio fields
    /// plus any QuickTime version 1/2 extension.
    pub(crate) fn fixed_len(&self) -> usize {
        crate::quicktime::sound::fixed_len(&self.quicktime)
    }

    /// The children, in wire order.
    #[must_use]
    pub fn children(&self) -> &[C] {
        &self.children
    }

    /// Bytes after the last complete child, kept as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    pub(crate) fn parse_accepting(
        bytes: &[u8],
        accepted: &[[u8; BOX_TYPE_SIZE]],
        what: &'static str,
    ) -> Result<Self> {
        let fourcc = check_fourcc(bytes, accepted, what)?;
        let e = parse_audio_sample_entry(bytes, what)?;
        Ok(Self {
            fourcc,
            reserved: e.reserved,
            entry_version: e.entry_version,
            reserved_1: e.reserved_1,
            data_reference_index: e.data_reference_index,
            channelcount: e.channelcount,
            samplesize: e.samplesize,
            compression_id_and_packet_size: e.compression_id_and_packet_size,
            samplerate: e.samplerate,
            quicktime: e.quicktime,
            children: e.config_boxes.into_iter().map(C::from_opaque).collect(),
            trailing: e.trailing,
        })
    }

    fn region(&self) -> Result<Vec<u8>> {
        let mut region = alloc::vec![0u8; children_len(&self.children) + self.trailing.len()];
        let mut c = 0usize;
        write_children(&mut region, &mut c, &self.children)?;
        put(&mut region, &mut c, &self.trailing);
        Ok(region)
    }
}

impl<C: EntryChild> Serialize for AudioCodecEntry<C> {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(
            BOX_HEADER_MIN_SIZE
                + self.fixed_len()
                + children_len(&self.children)
                + self.trailing.len(),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        need_out(buf, self.serialized_len(), "AudioCodecEntry")?;
        let region = self.region()?;
        serialize_audio_sample_entry(
            buf,
            AudioSampleEntryFields {
                fourcc: &self.fourcc,
                reserved: self.reserved,
                entry_version: self.entry_version,
                reserved_1: self.reserved_1,
                data_reference_index: self.data_reference_index,
                channelcount: self.channelcount,
                samplesize: self.samplesize,
                compression_id_and_packet_size: self.compression_id_and_packet_size,
                samplerate: self.samplerate,
                quicktime: &self.quicktime,
                config_boxes: &[],
                trailing: &region,
            },
        )
    }
}

/// A sample entry whose fixed part is the plain `SampleEntry`
/// (`reserved[6]`, `data_reference_index`), with codec-typed children.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct PlainCodecEntry<C> {
    fourcc: [u8; BOX_TYPE_SIZE],
    reserved: [u8; SAMPLE_ENTRY_RESERVED_LEN],
    data_reference_index: u16,
    children: Vec<C>,
    trailing: Vec<u8>,
}

impl<C: EntryChild> PlainCodecEntry<C> {
    /// An entry of type `fourcc` naming the file's own data.
    #[must_use]
    pub fn new(fourcc: [u8; BOX_TYPE_SIZE], children: Vec<C>) -> Self {
        Self {
            fourcc,
            reserved: [0; SAMPLE_ENTRY_RESERVED_LEN],
            data_reference_index: DATA_REFERENCE_INDEX_SELF,
            children,
            trailing: Vec::new(),
        }
    }

    /// The entry's four-CC.
    #[must_use]
    pub const fn fourcc(&self) -> [u8; BOX_TYPE_SIZE] {
        self.fourcc
    }

    /// The SampleEntry `reserved[6]` bytes.
    #[must_use]
    pub const fn reserved(&self) -> [u8; SAMPLE_ENTRY_RESERVED_LEN] {
        self.reserved
    }

    /// `data_reference_index`.
    #[must_use]
    pub const fn data_reference_index(&self) -> u16 {
        self.data_reference_index
    }

    /// The children, in wire order.
    #[must_use]
    pub fn children(&self) -> &[C] {
        &self.children
    }

    /// Bytes after the last complete child, kept as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    pub(crate) fn parse_accepting(
        bytes: &[u8],
        accepted: &[[u8; BOX_TYPE_SIZE]],
        what: &'static str,
    ) -> Result<Self> {
        let fourcc = check_fourcc(bytes, accepted, what)?;
        let body = crate::box_types::box_body(bytes, SAMPLE_ENTRY_FIXED_LEN, what)?;
        let mut reserved = [0u8; SAMPLE_ENTRY_RESERVED_LEN];
        reserved.copy_from_slice(&body[..SAMPLE_ENTRY_RESERVED_LEN]);
        let (children, trailing) = read_children(&body[SAMPLE_ENTRY_FIXED_LEN..]);
        Ok(Self {
            fourcc,
            reserved,
            data_reference_index: Reader::at(body, SAMPLE_ENTRY_RESERVED_LEN).u16("u16 field")?,
            children,
            trailing,
        })
    }
}

impl<C: EntryChild> Serialize for PlainCodecEntry<C> {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(
            BOX_HEADER_MIN_SIZE
                + SAMPLE_ENTRY_FIXED_LEN
                + children_len(&self.children)
                + self.trailing.len(),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "PlainCodecEntry")?;
        let mut c = write_box_header(buf, &self.fourcc, need)?;
        put(buf, &mut c, &self.reserved);
        put(buf, &mut c, &self.data_reference_index.to_be_bytes());
        write_children(buf, &mut c, &self.children)?;
        put(buf, &mut c, &self.trailing);
        Ok(c)
    }
}

/// Map a bit-level read or write failure to the box it happened in.
pub(crate) fn bit_error(what: &'static str) -> impl Fn(broadcast_core::bits::BitError) -> Error {
    move |_| Error::InvalidInput(what)
}

/// Read an `n`-bit field (`n` at most 32).
pub(crate) fn read_field(
    reader: &mut broadcast_core::bits::BitReader<'_>,
    n: u32,
    what: &'static str,
) -> Result<u32> {
    let value = reader.read_bits(n, "value").map_err(bit_error(what))?;
    u32::try_from(value).map_err(|_| Error::InvalidInput(what))
}

/// Write an `n`-bit field, refusing a value that does not fit.
pub(crate) fn write_field(
    writer: &mut broadcast_core::bits::BitWriter<'_>,
    value: u32,
    n: u32,
    what: &'static str,
) -> Result<()> {
    writer
        .write_bits(u64::from(value), n, what)
        .map_err(bit_error(what))
}

/// A typed child's bytes in the compact header form, as an opaque child is
/// written: an entry child takes the 64-bit form only when its size needs it.
pub(crate) fn compact_child<T: Serialize<Error = Error>>(child: &T) -> Result<Vec<u8>> {
    let bytes = child.try_to_bytes()?;
    Ok(crate::box_types::compact_form(&bytes)?.into_owned())
}

/// Implement [`Parse`] for a codec entry alias accepting `accepted` four-CCs.
macro_rules! codec_entry_parse {
    ($entry:ident, $child:ty, [$($fourcc:expr),+ $(,)?], $what:literal) => {
        impl<'a> broadcast_core::Parse<'a> for $entry<$child> {
            type Error = crate::error::Error;

            fn parse(bytes: &'a [u8]) -> crate::error::Result<Self> {
                Self::parse_accepting(bytes, &[$($fourcc),+], $what)
            }
        }
    };
}
pub(crate) use codec_entry_parse;

/// Implement `name()`, [`EntryChild`] and [`Serialize`] for a child enum whose
/// typed variants each hold one box of a known four-CC and whose last variant
/// is `Other(OpaqueBox)`.
macro_rules! entry_child_impls {
    ($child:ident { $($variant:ident($ty:ty) = $fourcc:path, $name:literal;)+ }) => {
        impl $child {
            /// The child's kind.
            #[must_use]
            pub const fn name(&self) -> &'static str {
                match self {
                    $(Self::$variant(_) => $name,)+
                    Self::Other(_) => "other",
                }
            }
        }

        impl crate::codec_entry::sealed::Sealed for $child {}

        impl crate::codec_entry::EntryChild for $child {
            fn from_opaque(child: crate::box_support::OpaqueBox) -> Self {
                if child.to_end || child.largesize {
                    return Self::Other(child);
                }
                $(
                    if child.box_type == $fourcc
                        && let Some(typed) = crate::box_support::typed_child::<$ty>(&child)
                    {
                        return Self::$variant(typed);
                    }
                )+
                Self::Other(child)
            }
        }

        impl broadcast_core::Serialize for $child {
            type Error = crate::error::Error;

            fn serialized_len(&self) -> usize {
                match self {
                    $(Self::$variant(b) => crate::codec_entry::compact_child(b)
                        .map_or_else(|_| b.serialized_len(), |bytes| bytes.len()),)+
                    Self::Other(b) => b.serialized_len(),
                }
            }

            fn serialize_into(&self, buf: &mut [u8]) -> crate::error::Result<usize> {
                match self {
                    $(Self::$variant(b) => {
                        let bytes = crate::codec_entry::compact_child(b)?;
                        broadcast_core::len::need_out(buf, bytes.len(), stringify!($child))?;
                        buf[..bytes.len()].copy_from_slice(&bytes);
                        Ok(bytes.len())
                    })+
                    Self::Other(b) => b.serialize_into(buf),
                }
            }
        }
    };
}
pub(crate) use entry_child_impls;

#[cfg(test)]
mod tests {
    use super::*;
    use broadcast_core::Parse;

    #[derive(Debug, Clone, PartialEq, Eq)]
    struct Kept(OpaqueBox);

    impl sealed::Sealed for Kept {}

    impl EntryChild for Kept {
        fn from_opaque(child: OpaqueBox) -> Self {
            Self(child)
        }
    }

    impl Serialize for Kept {
        type Error = Error;
        fn serialized_len(&self) -> usize {
            self.0.serialized_len()
        }
        fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
            self.0.serialize_into(buf)
        }
    }

    codec_entry_parse!(PlainCodecEntry, Kept, [*b"evte"], "evte");

    #[test]
    fn a_plain_entry_keeps_children_and_tail() {
        let mut bytes = alloc::vec![0, 0, 0, 0, b'e', b'v', b't', b'e', 0, 0, 0, 0, 0, 0, 0, 2];
        bytes.extend_from_slice(&[0, 0, 0, 8, b'f', b'r', b'e', b'e', 0xAA]);
        bytes[3] = u8::try_from(bytes.len()).unwrap();
        let entry = PlainCodecEntry::<Kept>::parse(&bytes).unwrap();
        assert_eq!(entry.data_reference_index(), 2);
        assert_eq!(entry.children().len(), 1);
        assert_eq!(entry.trailing(), &[0xAA]);
        assert_eq!(entry.try_to_bytes().unwrap(), bytes);
    }
}
