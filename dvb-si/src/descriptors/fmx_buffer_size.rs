//! FmxBufferSize Descriptor — Rec. ITU-T H.222.0 (08/2023) | ISO/IEC 13818-1
//! §2.6.50, Table 2-80 (tag 0x22), which names it
//! `M4MuxBufferSize_descriptor`.
//!
//! Carries a `DefaultM4MuxBufferDescriptor()` followed by a loop of
//! `M4MuxBufferDescriptor()` entries, ISO/IEC 14496-1:2010 §7.4.2.8 and
//! §7.4.2.7
//! (`private/specs-verified/dvb/dvb-si/descriptors/iso_14496_1/7.4.2-m4mux-configuration.md`).
//! [`FmxBufferSizeDescriptor::typed_buffers`] reads both.
//!
//! The default record is a 24-bit size with no channel number (§7.4.2.8, and
//! the `sizeOfInstance-3` of §7.4.3.2). TSDuck writes a channel number ahead of
//! it, so its descriptors are a byte longer and are not valid here. No
//! broadcast capture carries the descriptor: the layout is built from the
//! specification only.

use super::descriptor_body;
use crate::error::{Error, Result};
use alloc::vec::Vec;
use broadcast_core::len::need_out;
use broadcast_core::wire::{Reader, Writer};
use broadcast_core::{Parse, Serialize};

/// Descriptor tag for FmxBufferSize_descriptor.
pub const TAG: u8 = 0x22;
const HEADER_LEN: usize = 2;

/// Byte width of `DefaultM4MuxBufferDescriptor()` (ISO/IEC 14496-1:2010
/// §7.4.2.8): a single 24-bit `FB_DefaultBufferSize`.
const DEFAULT_FLEX_MUX_BUFFER_DESCRIPTOR_LEN: usize = 3;

/// Byte width of one `M4MuxBufferDescriptor()` (ISO/IEC 14496-1:2010
/// §7.4.2.7): the `i += 4` step in Table 2-80's loop.
const FLEX_MUX_BUFFER_DESCRIPTOR_LEN: usize = 4;

/// `M4MuxBufferDescriptor()`: the buffer of one channel — ISO/IEC
/// 14496-1:2010 §7.4.2.7.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct M4MuxChannelBuffer {
    /// `m4MuxChannel`.
    pub channel: u8,
    /// `FB_BufferSize` (24 bits), bytes.
    pub buffer_size: u32,
}

impl M4MuxChannelBuffer {
    /// A `buffer_size`-byte buffer for `channel`.
    #[must_use]
    pub const fn new(channel: u8, buffer_size: u32) -> Self {
        Self {
            channel,
            buffer_size,
        }
    }
}

/// The buffer sizes of an M4Mux stream: the content of a
/// [`FmxBufferSizeDescriptor`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct M4MuxBufferSizes {
    /// `FB_DefaultBufferSize` (24 bits), bytes: every channel without an entry
    /// of its own.
    pub default_buffer_size: u32,
    /// The channels with a size of their own, in wire order.
    pub channels: Vec<M4MuxChannelBuffer>,
}

impl M4MuxBufferSizes {
    /// `default_buffer_size` for every channel but `channels`.
    #[must_use]
    pub const fn new(default_buffer_size: u32, channels: Vec<M4MuxChannelBuffer>) -> Self {
        Self {
            default_buffer_size,
            channels,
        }
    }
}

impl Serialize for M4MuxBufferSizes {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        DEFAULT_FLEX_MUX_BUFFER_DESCRIPTOR_LEN
            + self.channels.len() * FLEX_MUX_BUFFER_DESCRIPTOR_LEN
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        need_out(buf, self.serialized_len(), "M4MuxBufferSizes")?;
        let mut w = Writer::new(buf);
        w.u24::<Error>(self.default_buffer_size, "FB_DefaultBufferSize")?;
        for c in &self.channels {
            w.u8(c.channel, "m4MuxChannel")?;
            w.u24::<Error>(c.buffer_size, "FB_BufferSize")?;
        }
        Ok(w.position())
    }
}

/// Fields of the JSON form of [`FmxBufferSizeDescriptor`].
#[cfg(feature = "serde")]
const JSON_FIELDS: usize = 3;

/// FmxBufferSize Descriptor.
///
/// ```
/// use broadcast_core::{Parse, Serialize};
/// use dvb_si::descriptors::fmx_buffer_size::{
///     FmxBufferSizeDescriptor, M4MuxBufferSizes, M4MuxChannelBuffer,
/// };
///
/// let sizes = M4MuxBufferSizes::new(4096, vec![M4MuxChannelBuffer::new(17, 65_536)]);
/// let mut storage = Vec::new();
/// let bytes = FmxBufferSizeDescriptor::with_buffers(&sizes, &mut storage)
///     .and_then(|d| d.try_to_bytes())
///     .unwrap();
/// let read = FmxBufferSizeDescriptor::parse(&bytes).unwrap();
/// assert_eq!(read.typed_buffers().unwrap(), sizes);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "yoke", derive(yoke::Yokeable))]
pub struct FmxBufferSizeDescriptor<'a> {
    /// `DefaultM4MuxBufferDescriptor()`: exactly 3 bytes, always present (a
    /// body too short to hold it is rejected, r03-W15).
    ///
    /// **Deprecated:** read it through [`Self::typed_buffers`] and build with
    /// [`Self::with_buffers`]. The field is removed in the next breaking
    /// version (#5270).
    #[deprecated(
        since = "17.5.0",
        note = "read through `typed_buffers`, build with `with_buffers`; the field is removed in the next breaking version (#5270)"
    )]
    pub default_flex_mux_buffer_descriptor: &'a [u8],
    /// The `M4MuxBufferDescriptor()` loop, always a whole number of 4-byte
    /// entries.
    ///
    /// **Deprecated:** as `default_flex_mux_buffer_descriptor`.
    #[deprecated(
        since = "17.5.0",
        note = "read through `typed_buffers`, build with `with_buffers`; the field is removed in the next breaking version (#5270)"
    )]
    pub flex_mux_buffer_descriptors: &'a [u8],
}

impl<'a> FmxBufferSizeDescriptor<'a> {
    #[expect(deprecated)]
    const fn from_parts(default_buffer: &'a [u8], channel_buffers: &'a [u8]) -> Self {
        Self {
            default_flex_mux_buffer_descriptor: default_buffer,
            flex_mux_buffer_descriptors: channel_buffers,
        }
    }

    #[expect(deprecated)]
    const fn parts(&self) -> (&'a [u8], &'a [u8]) {
        (
            self.default_flex_mux_buffer_descriptor,
            self.flex_mux_buffer_descriptors,
        )
    }

    /// Build a descriptor that carries `sizes`, whose wire form is written to
    /// `storage` (cleared first) and borrowed from it.
    ///
    /// # Errors
    /// [`Error::FieldOverflow`] when a size does not fit 24 bits.
    pub fn with_buffers(sizes: &M4MuxBufferSizes, storage: &'a mut Vec<u8>) -> Result<Self> {
        storage.clear();
        sizes.serialize_append(storage)?;
        let (default_buffer, channel_buffers) = split_default(storage)?;
        Ok(Self::from_parts(default_buffer, channel_buffers))
    }

    /// The buffer sizes, typed.
    ///
    /// # Errors
    /// Never for a parsed descriptor, whose lengths the parser has checked; a
    /// hand-built one with a record of another length is refused as it is when
    /// serialized.
    pub fn typed_buffers(&self) -> Result<M4MuxBufferSizes> {
        self.check_lengths()?;
        let (default_buffer, channel_buffers) = self.parts();
        let default_buffer_size = Reader::new(default_buffer).u24("FB_DefaultBufferSize")?;
        let mut r = Reader::new(channel_buffers);
        let mut channels = Vec::new();
        while r.remaining() > 0 {
            channels.push(M4MuxChannelBuffer {
                channel: r.u8("m4MuxChannel")?,
                buffer_size: r.u24("FB_BufferSize")?,
            });
        }
        Ok(M4MuxBufferSizes {
            default_buffer_size,
            channels,
        })
    }

    fn check_lengths(&self) -> Result<()> {
        let (default_buffer, channel_buffers) = self.parts();
        if default_buffer.len() != DEFAULT_FLEX_MUX_BUFFER_DESCRIPTOR_LEN {
            return Err(Error::InvalidDescriptor {
                tag: TAG,
                reason: "DefaultFlexMuxBufferDescriptor must be exactly 3 bytes",
            });
        }
        if !channel_buffers
            .len()
            .is_multiple_of(FLEX_MUX_BUFFER_DESCRIPTOR_LEN)
        {
            return Err(Error::InvalidDescriptor {
                tag: TAG,
                reason: "FlexMuxBufferDescriptor loop is not a whole number of 4-byte entries",
            });
        }
        Ok(())
    }
}

fn split_default(body: &[u8]) -> Result<(&[u8], &[u8])> {
    body.split_at_checked(DEFAULT_FLEX_MUX_BUFFER_DESCRIPTOR_LEN)
        .ok_or(Error::InvalidDescriptor {
            tag: TAG,
            reason: "FmxBufferSize_descriptor too short for DefaultFlexMuxBufferDescriptor",
        })
}

#[cfg(feature = "serde")]
impl serde::Serialize for FmxBufferSizeDescriptor<'_> {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> core::result::Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let (default_buffer, channel_buffers) = self.parts();
        let mut st = serializer.serialize_struct("FmxBufferSizeDescriptor", JSON_FIELDS)?;
        st.serialize_field("default_flex_mux_buffer_descriptor", &default_buffer)?;
        st.serialize_field("flex_mux_buffer_descriptors", &channel_buffers)?;
        match self.typed_buffers() {
            Ok(sizes) => st.serialize_field("typed_buffers", &sizes)?,
            Err(_) => st.skip_field("typed_buffers")?,
        }
        st.end()
    }
}

impl<'a> Parse<'a> for FmxBufferSizeDescriptor<'a> {
    type Error = crate::error::Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = descriptor_body(
            bytes,
            TAG,
            "FmxBufferSizeDescriptor",
            "unexpected tag for FmxBufferSize_descriptor",
        )?;
        // Table 2-80 has no length field: a body that cannot hold the default,
        // or whose remainder is not a whole number of entries, is not a valid
        // instance of this descriptor (r03-W15).
        let (default_buffer, channel_buffers) = split_default(body)?;
        if channel_buffers.len() % FLEX_MUX_BUFFER_DESCRIPTOR_LEN != 0 {
            return Err(Error::InvalidDescriptor {
                tag: TAG,
                reason: "FmxBufferSize_descriptor body is not a whole number of FlexMuxBufferDescriptor entries",
            });
        }
        Ok(Self::from_parts(default_buffer, channel_buffers))
    }
}

impl Serialize for FmxBufferSizeDescriptor<'_> {
    type Error = crate::error::Error;

    fn serialized_len(&self) -> usize {
        let (default_buffer, channel_buffers) = self.parts();
        HEADER_LEN + default_buffer.len() + channel_buffers.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        self.check_lengths()?;
        need_out(buf, len, "FmxBufferSizeDescriptor")?;
        crate::descriptors::write_descriptor_header(buf, TAG, len - HEADER_LEN)?;
        let (default_buffer, channel_buffers) = self.parts();
        let mut w = Writer::at(buf, HEADER_LEN);
        w.bytes(default_buffer, "DefaultM4MuxBufferDescriptor")?;
        w.bytes(channel_buffers, "M4MuxBufferDescriptor")?;
        Ok(len)
    }
}
impl<'a> crate::traits::DescriptorDef<'a> for FmxBufferSizeDescriptor<'a> {
    const TAG: u8 = TAG;
    const NAME: &'static str = "FMX_BUFFER_SIZE";
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn parse_default_only() {
        // 3-byte default, no entries: descriptor_length == 3.
        let bytes = [TAG, 3, 0xAA, 0xBB, 0xCC];
        let d = FmxBufferSizeDescriptor::parse(&bytes).unwrap();
        assert_eq!(d.parts().0, &[0xAA, 0xBB, 0xCC]);
        assert!(d.parts().1.is_empty());
    }

    #[test]
    fn parse_with_one_entry() {
        // 3-byte default + one 4-byte entry: descriptor_length == 7.
        let bytes = [TAG, 7, 0xAA, 0xBB, 0xCC, 0x01, 0x02, 0x03, 0x04];
        let d = FmxBufferSizeDescriptor::parse(&bytes).unwrap();
        assert_eq!(d.parts().0, &[0xAA, 0xBB, 0xCC]);
        assert_eq!(d.parts().1, &[0x01, 0x02, 0x03, 0x04]);
    }

    #[test]
    fn parse_rejects_body_shorter_than_default() {
        // The default record is mandatory (no optional marker in Table 2-80),
        // so an empty or 1-2 byte body is not a valid descriptor. The old
        // `len % 4` heuristic reported these as "default absent" (r03-W15).
        for len in [0usize, 1, 2] {
            let mut bytes = vec![TAG, len as u8];
            bytes.extend(core::iter::repeat_n(0u8, len));
            assert!(matches!(
                FmxBufferSizeDescriptor::parse(&bytes).unwrap_err(),
                Error::InvalidDescriptor { tag: TAG, .. }
            ));
        }
    }

    #[test]
    fn parse_rejects_partial_entry() {
        // 3 + 3 is not a whole number of 4-byte entries.
        let bytes = [TAG, 6, 0xAA, 0xBB, 0xCC, 0x01, 0x02, 0x03];
        assert!(matches!(
            FmxBufferSizeDescriptor::parse(&bytes).unwrap_err(),
            Error::InvalidDescriptor { tag: TAG, .. }
        ));
    }

    #[test]
    fn parse_rejects_wrong_tag() {
        let err = FmxBufferSizeDescriptor::parse(&[0x02, 0]).unwrap_err();
        assert!(matches!(err, Error::InvalidDescriptor { tag: 0x02, .. }));
    }

    #[test]
    fn serialize_round_trip() {
        let d = FmxBufferSizeDescriptor::from_parts(
            &[0xDD, 0xEE, 0xFF],
            &[0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08],
        );
        let mut buf = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut buf).unwrap();
        assert_eq!(buf[1], 3 + 8);
        let reparsed = FmxBufferSizeDescriptor::parse(&buf).unwrap();
        assert_eq!(d, reparsed);
    }

    #[test]
    fn serialize_rejects_malformed_layout() {
        let bad_default = FmxBufferSizeDescriptor::from_parts(&[0, 0], &[]);
        assert!(matches!(
            bad_default.serialize_into(&mut [0u8; 16]).unwrap_err(),
            Error::InvalidDescriptor { tag: TAG, .. }
        ));
        let bad_loop = FmxBufferSizeDescriptor::from_parts(&[0, 0, 0], &[1, 2, 3]);
        assert!(matches!(
            bad_loop.serialize_into(&mut [0u8; 16]).unwrap_err(),
            Error::InvalidDescriptor { tag: TAG, .. }
        ));
    }

    #[test]
    fn serialize_rejects_small_buffer() {
        let d = FmxBufferSizeDescriptor::from_parts(&[0, 0, 0], &[1, 2, 3, 4]);
        let mut tiny = vec![0u8; 3];
        let err = d.serialize_into(&mut tiny).unwrap_err();
        assert!(matches!(err, Error::OutputBufferTooSmall(..)));
    }

    #[test]
    fn typed_buffers_round_trip() {
        for (sizes, body) in [
            (M4MuxBufferSizes::new(0x01_0203, vec![]), vec![1, 2, 3]),
            (
                M4MuxBufferSizes::new(
                    0xFF_FFFF,
                    vec![
                        M4MuxChannelBuffer::new(17, 0x0D_C007),
                        M4MuxChannelBuffer::new(0, 0),
                    ],
                ),
                vec![0xFF, 0xFF, 0xFF, 17, 0x0D, 0xC0, 0x07, 0, 0, 0, 0],
            ),
        ] {
            let mut storage = vec![0xEE];
            let d = FmxBufferSizeDescriptor::with_buffers(&sizes, &mut storage).unwrap();
            assert_eq!(d.typed_buffers().unwrap(), sizes);
            let bytes = d.try_to_bytes().unwrap();
            assert_eq!(bytes[HEADER_LEN..], body);
            assert_eq!(FmxBufferSizeDescriptor::parse(&bytes).unwrap(), d);
        }
        let mut storage = Vec::new();
        let wide = M4MuxBufferSizes::new(0x0100_0000, vec![]);
        assert!(matches!(
            FmxBufferSizeDescriptor::with_buffers(&wide, &mut storage),
            Err(Error::FieldOverflow(_))
        ));
        assert!(matches!(
            FmxBufferSizeDescriptor::from_parts(&[0, 0], &[]).typed_buffers(),
            Err(Error::InvalidDescriptor { tag: TAG, .. })
        ));
    }

    #[test]
    fn changing_any_field_changes_the_bytes() {
        let bytes = |default, channel, size| {
            M4MuxBufferSizes::new(default, vec![M4MuxChannelBuffer::new(channel, size)])
                .try_to_bytes()
                .unwrap()
        };
        let base = bytes(1, 2, 3);
        assert_ne!(base, bytes(9, 2, 3));
        assert_ne!(base, bytes(1, 9, 3));
        assert_ne!(base, bytes(1, 2, 9));
    }
}
