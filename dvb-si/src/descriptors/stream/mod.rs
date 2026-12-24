//! DSM-CC stream descriptor namespace — [`AnyStreamDescriptor`] +
//! [`parse_stream_loop`].
//!
//! The descriptor list of a `table_id` 0x3D DSM-CC section (ISO/IEC 13818-6
//! `DSMCC_descriptor_list`) is its own tag space, not the EN 300 468 one:
//! ARIB STD-B24 gives tag 0x40 there to its General_event_descriptor, so it
//! must not come out as `network_name`. Typed here: 0x17
//! [`NptReferenceDescriptor`] and 0x1A [`StreamEventDescriptor`]. Every other
//! tag, including 0x16, 0x18 (NPT endpoint) and 0x19 (stream mode), is
//! `Unknown` with its body kept. Evidence and source standing:
//! `private/specs-verified/dvb/dvb-si/dsm-cc-stream-descriptors-evidence.md`.
//!
//! ```
//! use dvb_si::descriptors::stream::{parse_stream_loop, AnyStreamDescriptor};
//!
//! let loop_bytes = [
//!     0x1A, 0x0A, 0x00, 0x01, 0xFF, 0xFF, 0xFF, 0xFE, 0x00, 0x00, 0x00, 0x00,
//!     0x40, 0x01, 0xAA,
//! ];
//! let items: Vec<_> = parse_stream_loop(&loop_bytes).collect();
//! assert!(matches!(items[0].as_ref().unwrap(), AnyStreamDescriptor::StreamEvent(e) if e.event_id == 1));
//! assert!(matches!(items[1].as_ref().unwrap(), AnyStreamDescriptor::Unknown { tag: 0x40, .. }));
//! ```

pub mod npt_reference;
pub mod selector;
pub mod stream_event;

pub use npt_reference::NptReferenceDescriptor;
pub use selector::StreamDescriptorSelector;
pub use stream_event::StreamEventDescriptor;

use crate::descriptors::tag_namespace::declare_tag_namespace;

declare_tag_namespace! {'a;
    enum AnyStreamDescriptor, space "DSM-CC stream", spec "ISO/IEC 13818-6, ARIB STD-B24 vol. 3 §7.1, TS 102 727 B.2.4.2", names "`\"NPT_REFERENCE\"`, `\"STREAM_EVENT\"`";
    NptReference = 0x17 => crate::descriptors::stream::npt_reference::NptReferenceDescriptor,
    StreamEvent  = 0x1A => crate::descriptors::stream::stream_event::StreamEventDescriptor<'a>,
}

/// Lazily walk a raw stream descriptor loop. Never panics.
///
/// Per-descriptor parse errors yield `Err` and iteration continues (the
/// `descriptor_length` field bounds each entry, so the walker can always
/// advance past a malformed body). A truncated final header or body yields
/// one `Err` and then the iterator fuses.
#[must_use]
pub fn parse_stream_loop(bytes: &[u8]) -> StreamDescriptorIter<'_> {
    StreamDescriptorIter {
        bytes,
        pos: 0,
        fused: false,
    }
}

/// Iterator over a raw stream descriptor loop; see [`parse_stream_loop`].
#[derive(Debug, Clone)]
pub struct StreamDescriptorIter<'a> {
    bytes: &'a [u8],
    pos: usize,
    fused: bool,
}

impl<'a> Iterator for StreamDescriptorIter<'a> {
    type Item = crate::error::Result<AnyStreamDescriptor<'a>>;

    fn next(&mut self) -> Option<Self::Item> {
        let (tag, full) = match crate::descriptors::any::next_loop_entry(
            self.bytes,
            &mut self.pos,
            &mut self.fused,
        )? {
            Ok(v) => v,
            Err(e) => return Some(Err(e)),
        };
        Some(match AnyStreamDescriptor::dispatch(tag, full) {
            Some(res) => res,
            None => Ok(AnyStreamDescriptor::Unknown {
                tag,
                body: &full[2..],
            }),
        })
    }
}

impl core::iter::FusedIterator for StreamDescriptorIter<'_> {}

/// A raw stream descriptor loop, borrowed from the section. Zero-copy: walk it
/// typed via [`StreamDescriptorLoop::iter`]; serde serializes the typed walk.
///
/// This mirrors [`crate::descriptors::DescriptorLoop`] for the stream-descriptor namespace.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "yoke", derive(yoke::Yokeable))]
pub struct StreamDescriptorLoop<'a>(&'a [u8]);

impl<'a> StreamDescriptorLoop<'a> {
    /// Wrap a raw stream descriptor-loop slice (the `descriptor()` bytes only —
    /// no enclosing length field).
    #[must_use]
    pub const fn new(raw: &'a [u8]) -> Self {
        Self(raw)
    }

    /// The raw wire bytes of the loop, verbatim.
    #[must_use]
    pub const fn raw(&self) -> &'a [u8] {
        self.0
    }

    /// Lazily walk the loop, yielding one typed [`AnyStreamDescriptor`] per entry
    /// (or [`AnyStreamDescriptor::Unknown`] for tags with no implementation).
    /// Delegates to [`parse_stream_loop`]; never panics.
    #[must_use]
    pub fn iter(&self) -> StreamDescriptorIter<'a> {
        parse_stream_loop(self.0)
    }
}

#[cfg(feature = "serde")]
impl serde::Serialize for StreamDescriptorLoop<'_> {
    /// Serializes as a sequence of the typed walk: each `Ok(d)` becomes the
    /// [`AnyStreamDescriptor`] (camelCase external tagging), and each `Err(e)`
    /// becomes a `{"parseError": "<Display>"}` map — parse errors are
    /// surfaced, never silently dropped (r03-W13, matching
    /// [`DescriptorLoop`](crate::descriptors::DescriptorLoop)'s serde impl).
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        struct Entry<'a>(crate::error::Result<AnyStreamDescriptor<'a>>);
        impl serde::Serialize for Entry<'_> {
            fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                match &self.0 {
                    Ok(d) => d.serialize(s),
                    Err(e) => {
                        use serde::ser::SerializeMap;
                        let mut m = s.serialize_map(Some(1))?;
                        m.serialize_entry("parseError", &alloc::string::ToString::to_string(e))?;
                        m.end()
                    }
                }
            }
        }
        s.collect_seq(self.iter().map(Entry))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    #[test]
    fn own_tag_space_and_unknown_tags_are_carried() {
        let buf = [
            0x40, 0x02, 0x01, 0x02, 0x16, 0x00, 0x18, 0x01, 0xAA, 0x19, 0x00,
        ];
        let items: Vec<_> = parse_stream_loop(&buf).collect();
        assert_eq!(items.len(), 4);
        for (item, tag) in items.iter().zip([0x40, 0x16, 0x18, 0x19]) {
            assert!(
                matches!(item.as_ref().unwrap(), AnyStreamDescriptor::Unknown { tag: t, .. } if *t == tag)
            );
        }
    }

    #[test]
    fn dispatched_tags_are_exactly_17_and_1a() {
        assert_eq!(AnyStreamDescriptor::DISPATCHED_TAGS, &[0x17, 0x1A]);
    }

    #[test]
    fn typed_error_surfaces_and_walk_continues() {
        let buf = [0x1A, 0x01, 0x00, 0x40, 0x00];
        let items: Vec<_> = parse_stream_loop(&buf).collect();
        assert_eq!(items.len(), 2);
        assert!(items[0].is_err());
        assert!(items[1].is_ok());
    }

    #[cfg(feature = "serde")]
    #[test]
    fn serde_surfaces_parse_errors() {
        let json = serde_json::to_string(&StreamDescriptorLoop::new(&[0x17, 0x01, 0x00])).unwrap();
        assert!(json.contains("parseError"), "{json}");
    }
}
