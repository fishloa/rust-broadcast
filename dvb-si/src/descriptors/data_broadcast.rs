//! Data Broadcast Descriptor — ETSI EN 300 468 V1.20.1 §6.2.11 (tag 0x64).
//!
//! Table 31 (PDF p. 71). Identifies a data broadcast component: its
//! data_broadcast_id, the component_tag tying it to a stream_identifier, a
//! selector whose layout the id chooses, plus a localised text description in
//! one language.
//!
//! [`DataBroadcastDescriptor::typed_selector`] reads the selector as a
//! [`Selector`]; each of its types cites the standard and table it follows.
//!
//! ```
//! use broadcast_core::{Parse, Serialize};
//! use dvb_si::descriptors::data_broadcast::{
//!     DataBroadcastDescriptor, DatagramAlignment, MacAddressRange,
//!     MultiprotocolEncapsulationInfo, Selector,
//! };
//! use dvb_si::descriptors::data_broadcast_id::DATA_BROADCAST_ID_MPE;
//! use dvb_si::text::{DvbText, LangCode};
//!
//! let selector = Selector::MultiprotocolEncapsulation(MultiprotocolEncapsulationInfo::new(
//!     MacAddressRange::Bytes6To1,
//!     true,
//!     DatagramAlignment::Bits8,
//!     1,
//! ));
//! let mut storage = Vec::new();
//! let d = DataBroadcastDescriptor::with_selector(
//!     DATA_BROADCAST_ID_MPE,
//!     3,
//!     &selector,
//!     LangCode::new(*b"ENG"),
//!     DvbText::new(b"PUSH"),
//!     &mut storage,
//! )
//! .unwrap();
//! let bytes = d.try_to_bytes().unwrap();
//! assert_eq!(DataBroadcastDescriptor::parse(&bytes).unwrap().typed_selector(), selector);
//! ```

mod selector;

pub use selector::{
    APPLICATION_TYPE_RESERVED_BITS, ApplicationPresence, CAROUSEL_RESERVED_BITS,
    CAROUSEL_TYPE_BITS, CarouselParameters, CarouselType, DataCarouselInfo, DatagramAlignment,
    HIGHER_PROTOCOL_BITS, HIGHER_PROTOCOL_RESERVED_BITS, HigherProtocol, HigherProtocolInfo,
    LEAK_RATE_RESERVED_BITS, MAC_ADDRESS_RANGE_BITS, MPE_RESERVED_BITS, MacAddressRange,
    MultiprotocolEncapsulationInfo, ObjectCarouselInfo, ObjectName, Selector,
};
pub(super) use selector::{read_application_type, write_application_type};

use super::descriptor_body;
use crate::descriptors::lang_text::LANG_LEN;
use crate::error::{Error, Result};
use crate::text::{DvbText, LangCode};
use alloc::vec::Vec;
use broadcast_core::len::need_out;
use broadcast_core::{Parse, Serialize};

/// Descriptor tag for data_broadcast_descriptor.
pub const TAG: u8 = 0x64;
const HEADER_LEN: usize = 2;
const ID_LEN: usize = 2;
const COMPONENT_TAG_LEN: usize = 1;
const SELECTOR_LEN_FIELD: usize = 1;
const TEXT_LEN_FIELD: usize = 1;

/// Returns the well-known name for a `data_broadcast_id`, or `None` if the
/// ID is not recognised.
///
/// Delegates to [`super::data_broadcast_id::data_broadcast_id_name`] as the
/// single source of truth.
#[must_use]
pub fn data_broadcast_id_name(id: u16) -> Option<&'static str> {
    super::data_broadcast_id::data_broadcast_id_name(id)
}

/// Fields of the JSON form of [`DataBroadcastDescriptor`].
#[cfg(feature = "serde")]
const JSON_FIELDS: usize = 6;

/// Data Broadcast Descriptor (tag 0x64).
///
/// The JSON form carries the `selector` bytes and, for the ids whose selector
/// a standard defines, [`Self::typed_selector`] beside them.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "yoke", derive(yoke::Yokeable))]
pub struct DataBroadcastDescriptor<'a> {
    /// 16-bit data_broadcast_id (ETSI TS 101 162 registration).
    pub data_broadcast_id: u16,
    /// component_tag linking this entry to a stream_identifier_descriptor.
    pub component_tag: u8,
    /// The `selector_byte` run (wire bytes, unchanged on round-trip).
    ///
    /// **Deprecated:** read it through [`Self::typed_selector`]
    /// ([`Selector::Raw`] and [`Selector::Unparsed`] carry the bytes that have
    /// no typed form) and build with [`Self::with_selector`]. The field is
    /// removed in the next breaking version (#5270).
    #[deprecated(
        since = "17.5.0",
        note = "read through `typed_selector`, build with `with_selector`; the field is removed in the next breaking version (#5270)"
    )]
    pub selector: &'a [u8],
    /// ISO 639-2 language code of the text description.
    pub language_code: LangCode,
    /// DVB Annex-A encoded text description.
    pub text: DvbText<'a>,
}

impl<'a> DataBroadcastDescriptor<'a> {
    #[expect(deprecated)]
    const fn assemble(
        data_broadcast_id: u16,
        component_tag: u8,
        selector: &'a [u8],
        language_code: LangCode,
        text: DvbText<'a>,
    ) -> Self {
        Self {
            data_broadcast_id,
            component_tag,
            selector,
            language_code,
            text,
        }
    }

    #[expect(deprecated)]
    const fn selector_bytes(&self) -> &'a [u8] {
        self.selector
    }

    /// Build a descriptor that carries `selector`, whose wire form is written
    /// to `storage` (cleared first) and borrowed from it.
    ///
    /// # Errors
    /// Those of serializing `selector`.
    pub fn with_selector(
        data_broadcast_id: u16,
        component_tag: u8,
        selector: &Selector<'_>,
        language_code: LangCode,
        text: DvbText<'a>,
        storage: &'a mut Vec<u8>,
    ) -> Result<Self> {
        storage.clear();
        selector.serialize_append(storage)?;
        Ok(Self::assemble(
            data_broadcast_id,
            component_tag,
            storage,
            language_code,
            text,
        ))
    }

    /// The selector typed by `data_broadcast_id`. Bytes that do not follow
    /// their layout are [`Selector::Unparsed`] and never fail the descriptor.
    #[must_use]
    pub fn typed_selector(&self) -> Selector<'a> {
        Selector::read(self.data_broadcast_id, self.selector_bytes())
    }
}

#[cfg(feature = "serde")]
impl serde::Serialize for DataBroadcastDescriptor<'_> {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> core::result::Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut st = serializer.serialize_struct("DataBroadcastDescriptor", JSON_FIELDS)?;
        st.serialize_field("data_broadcast_id", &self.data_broadcast_id)?;
        st.serialize_field("component_tag", &self.component_tag)?;
        st.serialize_field("selector", &self.selector_bytes())?;
        match self.typed_selector() {
            Selector::Raw(_) => st.skip_field("typed_selector")?,
            typed => st.serialize_field("typed_selector", &typed)?,
        }
        st.serialize_field("language_code", &self.language_code)?;
        st.serialize_field("text", &self.text)?;
        st.end()
    }
}

impl<'a> Parse<'a> for DataBroadcastDescriptor<'a> {
    type Error = crate::error::Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let min_body = ID_LEN + COMPONENT_TAG_LEN + SELECTOR_LEN_FIELD + LANG_LEN + TEXT_LEN_FIELD;
        let body = descriptor_body(
            bytes,
            TAG,
            "DataBroadcastDescriptor",
            "unexpected tag for data_broadcast_descriptor",
        )?;
        if body.len() < min_body {
            return Err(Error::InvalidDescriptor {
                tag: TAG,
                reason: "data_broadcast_descriptor body shorter than minimum 8 bytes",
            });
        }
        let (id_bytes, _) = body
            .split_first_chunk::<ID_LEN>()
            .ok_or(Error::InvalidDescriptor {
                tag: TAG,
                reason: "data_broadcast_descriptor body shorter than minimum 8 bytes",
            })?;
        let data_broadcast_id = u16::from_be_bytes(*id_bytes);
        let mut pos = ID_LEN;
        let component_tag = body[pos];
        pos += COMPONENT_TAG_LEN;

        let selector_length = body[pos] as usize;
        pos += SELECTOR_LEN_FIELD;
        let selector_end = pos + selector_length;
        // Need selector + lang(3) + text_length(1) to still fit.
        if selector_end + LANG_LEN + TEXT_LEN_FIELD > body.len() {
            return Err(Error::InvalidDescriptor {
                tag: TAG,
                reason: "selector_length runs past descriptor end",
            });
        }
        let selector = &body[pos..selector_end];
        pos = selector_end;

        let mut language_code_bytes = [0u8; LANG_LEN];
        language_code_bytes.copy_from_slice(&body[pos..pos + LANG_LEN]);
        let language_code = LangCode::new(language_code_bytes);
        pos += LANG_LEN;

        let text_length = body[pos] as usize;
        pos += TEXT_LEN_FIELD;
        let text_end = pos + text_length;
        if text_end > body.len() {
            return Err(Error::InvalidDescriptor {
                tag: TAG,
                reason: "text_length runs past descriptor end",
            });
        }
        let text = DvbText::new(&body[pos..text_end]);
        if text_end != body.len() {
            // text_length closes the descriptor (EN 300 468 §6.2.11); trailing
            // bytes used to be dropped on re-serialize (r03-W9).
            return Err(Error::InvalidDescriptor {
                tag: TAG,
                reason: "data_broadcast_descriptor has trailing bytes after text",
            });
        }

        Ok(Self::assemble(
            data_broadcast_id,
            component_tag,
            selector,
            language_code,
            text,
        ))
    }
}

impl Serialize for DataBroadcastDescriptor<'_> {
    type Error = crate::error::Error;
    fn serialized_len(&self) -> usize {
        HEADER_LEN
            + ID_LEN
            + COMPONENT_TAG_LEN
            + SELECTOR_LEN_FIELD
            + self.selector_bytes().len()
            + LANG_LEN
            + TEXT_LEN_FIELD
            + self.text.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        let body = len - HEADER_LEN;
        need_out(buf, len, "DataBroadcastDescriptor")?;
        crate::descriptors::write_descriptor_header(buf, TAG, body)?;
        let mut pos = HEADER_LEN;
        buf[pos..pos + ID_LEN].copy_from_slice(&self.data_broadcast_id.to_be_bytes());
        pos += ID_LEN;
        buf[pos] = self.component_tag;
        pos += COMPONENT_TAG_LEN;
        buf[pos] = broadcast_core::len::fit_u8(self.selector_bytes().len(), "selector_length")?;
        pos += SELECTOR_LEN_FIELD;
        buf[pos..pos + self.selector_bytes().len()].copy_from_slice(self.selector_bytes());
        pos += self.selector_bytes().len();
        buf[pos..pos + LANG_LEN].copy_from_slice(&self.language_code.get());
        pos += LANG_LEN;
        buf[pos] = broadcast_core::len::fit_u8(self.text.len(), "text_length")?;
        pos += TEXT_LEN_FIELD;
        buf[pos..pos + self.text.len()].copy_from_slice(self.text.raw());
        Ok(len)
    }
}
impl<'a> crate::traits::DescriptorDef<'a> for DataBroadcastDescriptor<'a> {
    const TAG: u8 = TAG;
    const NAME: &'static str = "DATA_BROADCAST";
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn build(id: u16, ctag: u8, selector: &[u8], lang: [u8; 3], text: &[u8]) -> Vec<u8> {
        let body = ID_LEN
            + COMPONENT_TAG_LEN
            + SELECTOR_LEN_FIELD
            + selector.len()
            + LANG_LEN
            + TEXT_LEN_FIELD
            + text.len();
        let mut v = Vec::with_capacity(HEADER_LEN + body);
        v.push(TAG);
        v.push(body as u8);
        v.extend_from_slice(&id.to_be_bytes());
        v.push(ctag);
        v.push(selector.len() as u8);
        v.extend_from_slice(selector);
        v.extend_from_slice(&lang);
        v.push(text.len() as u8);
        v.extend_from_slice(text);
        v
    }

    #[test]
    fn parse_extracts_all_fields() {
        let bytes = build(0x000B, 0x12, &[0xAA, 0xBB], *b"eng", b"Hello");
        let d = DataBroadcastDescriptor::parse(&bytes).unwrap();
        assert_eq!(d.data_broadcast_id, 0x000B);
        assert_eq!(d.component_tag, 0x12);
        assert_eq!(d.selector_bytes(), &[0xAA, 0xBB]);
        assert_eq!(d.language_code, LangCode::new(*b"eng"));
        assert_eq!(d.text.raw(), b"Hello");
    }

    #[test]
    fn data_broadcast_id_name_verified() {
        assert_eq!(data_broadcast_id_name(0x0006), Some("Data Carousel"));
        assert_eq!(data_broadcast_id_name(0x0123), Some("HbbTV"));
        assert_eq!(
            data_broadcast_id_name(0x000B),
            Some("IP/MAC Notification (INT)")
        );
    }

    #[test]
    fn data_broadcast_id_name_removed_entries_return_none() {
        assert_eq!(data_broadcast_id_name(0x00F2), None);
    }

    #[test]
    fn data_broadcast_id_name_unknown() {
        assert_eq!(data_broadcast_id_name(0x0000), None);
    }

    #[test]
    fn parse_accepts_empty_selector_and_text() {
        let bytes = build(0x0001, 0x00, &[], *b"fra", b"");
        let d = DataBroadcastDescriptor::parse(&bytes).unwrap();
        assert!(d.selector_bytes().is_empty());
        assert!(d.text.raw().is_empty());
        assert_eq!(d.language_code, LangCode::new(*b"fra"));
    }

    #[test]
    fn parse_rejects_wrong_tag() {
        let mut bytes = build(0x0001, 0x00, &[], *b"eng", b"");
        bytes[0] = 0x65;
        let err = DataBroadcastDescriptor::parse(&bytes).unwrap_err();
        assert!(matches!(err, Error::InvalidDescriptor { tag: 0x65, .. }));
    }

    #[test]
    fn parse_rejects_short_buffer() {
        let err = DataBroadcastDescriptor::parse(&[TAG]).unwrap_err();
        assert!(matches!(err, Error::BufferTooShort(..)));
    }

    #[test]
    fn parse_rejects_body_too_short() {
        // length=4: cannot hold the 8-byte minimum.
        let err = DataBroadcastDescriptor::parse(&[TAG, 4, 0, 0, 0, 0]).unwrap_err();
        assert!(matches!(err, Error::InvalidDescriptor { .. }));
    }

    #[test]
    fn parse_rejects_selector_length_overrun() {
        // selector_length=200 but body is tiny.
        let bytes = [TAG, 8, 0x00, 0x0B, 0x12, 200, b'e', b'n', b'g', 0];
        let err = DataBroadcastDescriptor::parse(&bytes).unwrap_err();
        assert!(matches!(err, Error::InvalidDescriptor { .. }));
    }

    #[test]
    fn parse_rejects_text_length_overrun() {
        // selector_length=0, lang present, text_length=5 but no text bytes.
        let bytes = [TAG, 8, 0x00, 0x0B, 0x12, 0, b'e', b'n', b'g', 5];
        let err = DataBroadcastDescriptor::parse(&bytes).unwrap_err();
        assert!(matches!(err, Error::InvalidDescriptor { .. }));
    }

    #[test]
    fn serialize_round_trip() {
        let bytes = build(0x0123, 0x45, &[0xDE, 0xAD], *b"deu", b"Daten");
        let parsed = DataBroadcastDescriptor::parse(&bytes).unwrap();
        let mut buf = vec![0u8; parsed.serialized_len()];
        parsed.serialize_into(&mut buf).unwrap();
        assert_eq!(buf, bytes);
        let re = DataBroadcastDescriptor::parse(&buf).unwrap();
        assert_eq!(parsed, re);
    }

    #[test]
    fn serialize_rejects_too_small_buffer() {
        let d = DataBroadcastDescriptor::assemble(
            0x0001,
            0x00,
            &[],
            LangCode::new(*b"eng"),
            DvbText::new(&[]),
        );
        let mut tiny = [0u8; 4];
        let err = d.serialize_into(&mut tiny).unwrap_err();
        assert!(matches!(err, Error::OutputBufferTooSmall(..)));
    }

    #[test]
    fn serialize_rejects_over_range_selector() {
        let sel = vec![0u8; 256];
        let d = DataBroadcastDescriptor::assemble(
            0x0001,
            0x00,
            &sel,
            LangCode::new(*b"eng"),
            DvbText::new(&[]),
        );
        let mut buf = vec![0u8; d.serialized_len()];
        let err = d.serialize_into(&mut buf).unwrap_err();
        assert!(matches!(err, Error::FieldOverflow(_)));
    }

    #[test]
    fn serialize_rejects_over_range_body() {
        // selector 250 + text 10 + fixed 7 = 267 > 255, both sub-fields in range.
        let sel = vec![0u8; 250];
        let txt = vec![0u8; 10];
        let d = DataBroadcastDescriptor::assemble(
            0x0001,
            0x00,
            &sel,
            LangCode::new(*b"eng"),
            DvbText::new(&txt),
        );
        let mut buf = vec![0u8; d.serialized_len()];
        let err = d.serialize_into(&mut buf).unwrap_err();
        assert!(matches!(err, Error::FieldOverflow(_)));
    }

    #[cfg(feature = "serde")]
    #[test]
    fn serde_serialize_is_stable() {
        let d = DataBroadcastDescriptor::assemble(
            0x000B,
            0x09,
            &[0x01, 0x02],
            LangCode::new(*b"eng"),
            DvbText::new(b"Text"),
        );
        let json = serde_json::to_string(&d).unwrap();
        assert!(json.contains("\"data_broadcast_id\""));
        assert!(json.contains("\"component_tag\""));
        assert!(json.contains("\"eng\""));
        assert!(json.contains("\"Text\""));
    }

    #[test]
    fn parse_rejects_trailing_bytes_after_text() {
        let mut bytes = build(0x0001, 0x02, &[0xAA], *b"eng", b"hi");
        // text_length closes the descriptor; a byte after it used to be
        // dropped on re-serialize (r03-W9). Re-length the descriptor too so
        // the header check is not what rejects it.
        bytes.push(0xFF);
        bytes[1] += 1;
        assert!(matches!(
            DataBroadcastDescriptor::parse(&bytes).unwrap_err(),
            Error::InvalidDescriptor { tag: TAG, .. }
        ));
    }
}
