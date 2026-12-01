//! IOP::IOR and its component types for the DVB object-carousel profile.
//!
//! All wire layouts are from `private/specs-verified/dvb/dvb-si/text/iso_13818_6/` (ETSI TR 101 202
//! §4.7.3; see `4_3-iopior-syntax.md`, `4_5-biop-profile-body-syntax.md`,
//! `4_7-lite-options-profile-body-with-servicelocation-syntax.md`,
//! `4_8-dvb-carousel-nsap-address-syntax-20-bytes.md`).
//!
//! # Layout overview
//!
//! `IOP::IOR` (Table 4.3) → one or more `TaggedProfile` variants:
//! - [`TaggedProfile::Biop`] — BIOP Profile Body (Table 4.5): contains an
//!   [`ObjectLocation`] and a [`ConnBinder`] (each a [`LiteComponent`]).
//! - [`TaggedProfile::LiteOptions`] — Lite Options Profile Body (Table 4.7):
//!   contains a [`ServiceLocation`] (with an [`NsapAddress`]).
//! - [`TaggedProfile::Unknown`] — any other tag; data preserved raw.

use super::{
    BIOP_DELIVERY_PARA_USE, BYTE_ORDER_BIG_ENDIAN, TAG_BIOP, TAG_CONN_BINDER, TAG_LITE_OPTIONS,
    TAG_OBJECT_LOCATION, TAG_SERVICE_LOCATION,
};
use crate::error::{Error, Result};
use crate::wire::{U16_LEN, U32_LEN};
use alloc::vec::Vec;
use broadcast_core::len::need_out;
use broadcast_core::{Parse, ParsePrefix, Serialize};

// ── wire-layout byte counts ────────────────────────────────────────────────────

/// Width of a 16-bit wire field.
/// Width of a 32-bit wire field.
/// DVB alias `type_id` / `objectKind` width.
pub const OBJECT_KIND_LEN: usize = U32_LEN;

/// `type_id_length` field in the IOR header.
const IOR_TYPE_ID_LENGTH_LEN: usize = U32_LEN;
/// `taggedProfiles_count` field in the IOR header.
const IOR_PROFILES_COUNT_LEN: usize = U32_LEN;
/// IOR: type_id_length (4) + taggedProfiles_count (4).
const IOR_FIXED_LEN: usize = IOR_TYPE_ID_LENGTH_LEN + IOR_PROFILES_COUNT_LEN;
/// `profileId_tag` offset in a tagged profile.
const PROFILE_TAG_OFFSET: usize = 0;
/// `profileId_tag` width.
const PROFILE_TAG_LEN: usize = U32_LEN;
/// `profile_data_length` offset in a tagged profile.
const PROFILE_DATA_LEN_OFFSET: usize = PROFILE_TAG_OFFSET + PROFILE_TAG_LEN;
/// Per-profile: profileId_tag (4) + profile_data_length (4).
const PROFILE_HEADER_LEN: usize = PROFILE_DATA_LEN_OFFSET + U32_LEN;
/// BIOP Profile Body: byte_order (1) + liteComponents_count (1).
const BIOP_BODY_FIXED_LEN: usize = 2;
/// Mandatory liteComponents in a BIOP Profile Body.
const BIOP_MANDATORY_COMPONENTS: usize = 2;
/// `componentId_tag` offset in a liteComponent header.
const COMPONENT_TAG_OFFSET: usize = 0;
/// `componentId_tag` width.
const COMPONENT_TAG_LEN: usize = U32_LEN;
/// `component_data_length` offset in a liteComponent header.
const COMPONENT_DATA_LEN_OFFSET: usize = COMPONENT_TAG_OFFSET + COMPONENT_TAG_LEN;
/// Per liteComponent: componentId_tag (4) + component_data_length (1).
const COMPONENT_HEADER_LEN: usize = COMPONENT_DATA_LEN_OFFSET + 1;
/// `carousel_id` offset in an ObjectLocation.
const OL_CAROUSEL_ID_OFFSET: usize = 0;
/// `carousel_id` width.
const OL_CAROUSEL_ID_LEN: usize = U32_LEN;
/// `module_id` offset in an ObjectLocation.
const OL_MODULE_ID_OFFSET: usize = OL_CAROUSEL_ID_OFFSET + OL_CAROUSEL_ID_LEN;
/// `module_id` width.
const OL_MODULE_ID_LEN: usize = U16_LEN;
/// `version_major` offset in an ObjectLocation.
const OL_VERSION_MAJOR_OFFSET: usize = OL_MODULE_ID_OFFSET + OL_MODULE_ID_LEN;
/// `version_minor` offset in an ObjectLocation.
const OL_VERSION_MINOR_OFFSET: usize = OL_VERSION_MAJOR_OFFSET + 1;
/// `objectKey_length` offset in an ObjectLocation.
const OL_OBJECT_KEY_LEN_OFFSET: usize = OL_VERSION_MINOR_OFFSET + 1;
/// ObjectLocation fixed: carousel_id(4)+module_id(2)+version_major(1)+version_minor(1)+key_len(1) = 9.
const OBJECT_LOCATION_FIXED_LEN: usize = OL_OBJECT_KEY_LEN_OFFSET + 1;
/// ConnBinder fixed: taps_count(1).
const CONN_BINDER_FIXED_LEN: usize = 1;
/// `id` offset in a Tap.
const TAP_ID_OFFSET: usize = 0;
/// `id` width.
const TAP_ID_LEN: usize = U16_LEN;
/// `use` offset in a Tap.
const TAP_USE_OFFSET: usize = TAP_ID_OFFSET + TAP_ID_LEN;
/// `association_tag` offset in a Tap.
const TAP_ASSOCIATION_OFFSET: usize = TAP_USE_OFFSET + TAP_ID_LEN;
/// `selector_length` offset in a Tap.
const TAP_SELECTOR_LENGTH_OFFSET: usize = TAP_ASSOCIATION_OFFSET + TAP_ID_LEN;
/// Tap fixed: id(2)+use(2)+association_tag(2)+selector_length(1) = 7.
const TAP_FIXED_LEN: usize = TAP_SELECTOR_LENGTH_OFFSET + 1;
/// MESSAGE-selector layout: selector_type(2)+transactionId(4)+timeout(4).
const TAP_MESSAGE_SELECTOR_LEN: usize = 10;
/// `selector_type` width before the MESSAGE selector fields.
const SELECTOR_TYPE_LEN: usize = U16_LEN;
/// `transactionId` offset within a MESSAGE selector.
const SELECTOR_TRANSACTION_ID_OFFSET: usize = SELECTOR_TYPE_LEN;
/// `timeout` offset within a MESSAGE selector.
const SELECTOR_TIMEOUT_OFFSET: usize = SELECTOR_TRANSACTION_ID_OFFSET + U32_LEN;
/// LiteOptions Profile Body: byte_order(1) + component_count(1).
const LITE_OPTIONS_BODY_FIXED_LEN: usize = 2;
/// `componentId_tag` offset in a ServiceLocation component header.
const SERVICE_LOCATION_TAG_OFFSET: usize = 0;
/// `componentId_tag` width.
const SERVICE_LOCATION_TAG_LEN: usize = U32_LEN;
/// `component_data_length` offset in a ServiceLocation component header.
const SERVICE_LOCATION_DATA_LEN_OFFSET: usize =
    SERVICE_LOCATION_TAG_OFFSET + SERVICE_LOCATION_TAG_LEN;
/// ServiceLocation component header: componentId_tag(4)+component_data_length(4).
const SERVICE_LOCATION_COMP_HEADER_LEN: usize = SERVICE_LOCATION_DATA_LEN_OFFSET + U32_LEN;
/// serviceDomain_length(1) = 1 prefix before the 20-byte NSAP address.
const SERVICE_DOMAIN_LEN_FIELD: usize = 1;
/// `carouselId` offset in the NSAP address.
const NSAP_CAROUSEL_ID_OFFSET: usize = 2;
/// `carouselId` width in the NSAP address.
const NSAP_CAROUSEL_ID_LEN: usize = U32_LEN;
/// `specifierType` offset in the NSAP address.
const NSAP_SPECIFIER_TYPE_OFFSET: usize = NSAP_CAROUSEL_ID_OFFSET + NSAP_CAROUSEL_ID_LEN;
/// `specifierData` offset in the NSAP address.
const NSAP_SPECIFIER_DATA_OFFSET: usize = NSAP_SPECIFIER_TYPE_OFFSET + 1;
/// `specifierData` width in the NSAP address.
pub const NSAP_SPECIFIER_DATA_LEN: usize = 3;
/// `transport_stream_id` offset in the NSAP address.
const NSAP_TSID_OFFSET: usize = NSAP_SPECIFIER_DATA_OFFSET + NSAP_SPECIFIER_DATA_LEN;
/// 16-bit id field width in the NSAP address.
const NSAP_ID_LEN: usize = U16_LEN;
/// `original_network_id` offset in the NSAP address.
const NSAP_ONID_OFFSET: usize = NSAP_TSID_OFFSET + NSAP_ID_LEN;
/// `service_id` offset in the NSAP address.
const NSAP_SID_OFFSET: usize = NSAP_ONID_OFFSET + NSAP_ID_LEN;
/// Reserved-field offset in the NSAP address.
const NSAP_RESERVED_OFFSET: usize = NSAP_SID_OFFSET + NSAP_ID_LEN;
/// Reserved-field width in the NSAP address.
const NSAP_RESERVED_LEN: usize = U32_LEN;
/// DVB Carousel NSAP address: always 20 bytes.  See Table 4.8.
const NSAP_ADDRESS_LEN: usize = NSAP_RESERVED_OFFSET + NSAP_RESERVED_LEN;
/// NSAP: AFI(1)+Type(1)+carouselId(4)+specifierType(1)+specifierData(3)+tsid(2)+onid(2)+sid(2)+reserved(4) = 20.
const _NSAP_FIELDS_LEN: usize = NSAP_ADDRESS_LEN; // same constant, alias for clarity
/// CosNaming nameComponents_count in ServiceLocation: 32-bit.
const NAMING_COUNT_LEN: usize = U32_LEN;
/// id_length / kind_length in ServiceLocation CosNaming: 32-bit each.
const NAMING_FIELD_LEN: usize = U32_LEN;
/// initialContext_length in ServiceLocation: 32-bit.
const INITIAL_CONTEXT_LEN_FIELD: usize = U32_LEN;
/// Cap on preallocation from an untrusted entry count.
const MAX_ENTRIES_PREALLOC: usize = 16;
/// Smaller preallocation cap for component lists.
const MAX_COMPONENT_PREALLOC: usize = 8;

// ── ObjectKind ────────────────────────────────────────────────────────────────

/// DVB alias `type_id` values (4 bytes) that appear in IOR `type_id` and
/// BIOP object `objectKind` fields.  TR 101 202 §4.7.3.1, Table 4.4.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum ObjectKind {
    /// `"dir\0"` (0x64697200) — DSM::Directory.
    Directory,
    /// `"fil\0"` (0x66696C00) — DSM::File.
    File,
    /// `"str\0"` (0x73747200) — DSM::Stream.
    Stream,
    /// `"srg\0"` (0x73726700) — DSM::ServiceGateway.
    ServiceGateway,
    /// `"ste\0"` (0x73746500) — BIOP::StreamEvent.
    StreamEvent,
    /// Unknown 4-byte kind.
    Unknown([u8; OBJECT_KIND_LEN]),
}

impl ObjectKind {
    /// Parse 4 bytes into an `ObjectKind`.
    pub fn from_bytes(b: [u8; OBJECT_KIND_LEN]) -> Self {
        match &b {
            b"dir\0" => Self::Directory,
            b"fil\0" => Self::File,
            b"str\0" => Self::Stream,
            b"srg\0" => Self::ServiceGateway,
            b"ste\0" => Self::StreamEvent,
            _ => Self::Unknown(b),
        }
    }

    /// Serialize this kind to its 4-byte wire representation.
    pub fn to_bytes(&self) -> [u8; OBJECT_KIND_LEN] {
        match self {
            Self::Directory => *b"dir\0",
            Self::File => *b"fil\0",
            Self::Stream => *b"str\0",
            Self::ServiceGateway => *b"srg\0",
            Self::StreamEvent => *b"ste\0",
            Self::Unknown(b) => *b,
        }
    }
}

// ── Tap ───────────────────────────────────────────────────────────────────────

/// BIOP::Tap — one delivery-parameter or object-use tap.
/// TR 101 202 §4.7.3.2, Table 4.5 (ConnBinder Tap list).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Tap<'a> {
    /// `id` field — user private; typically 0.
    pub id: u16,
    /// `use` field — e.g. [`BIOP_DELIVERY_PARA_USE`].
    pub use_: u16,
    /// `association_tag` — ES on which this tap is broadcast.
    pub association_tag: u16,
    /// Raw selector bytes.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub selector: &'a [u8],
}

impl<'a> Tap<'a> {
    /// Returns the `transactionId` decoded from the selector when this is a
    /// `BIOP_DELIVERY_PARA_USE` tap with a 10-byte MESSAGE selector.
    ///
    /// Selector layout (when `use == 0x0016` and `selector.len() >= 10`):
    /// selector_type(2) | transactionId(4) | timeout(4).
    pub fn transaction_id(&self) -> Option<u32> {
        if self.use_ == BIOP_DELIVERY_PARA_USE && self.selector.len() >= TAP_MESSAGE_SELECTOR_LEN {
            let (chunk, _) = self.selector[SELECTOR_TRANSACTION_ID_OFFSET..]
                .split_first_chunk::<{ core::mem::size_of::<u32>() }>()?;
            Some(u32::from_be_bytes(*chunk))
        } else {
            None
        }
    }

    /// Returns the `timeout` (µs) decoded from the selector when this is a
    /// `BIOP_DELIVERY_PARA_USE` tap with a 10-byte MESSAGE selector.
    pub fn timeout(&self) -> Option<u32> {
        if self.use_ == BIOP_DELIVERY_PARA_USE && self.selector.len() >= TAP_MESSAGE_SELECTOR_LEN {
            let (chunk, _) = self.selector[SELECTOR_TIMEOUT_OFFSET..]
                .split_first_chunk::<{ core::mem::size_of::<u32>() }>()?;
            Some(u32::from_be_bytes(*chunk))
        } else {
            None
        }
    }

    pub(crate) fn serialized_len(&self) -> usize {
        TAP_FIXED_LEN + self.selector.len()
    }

    pub(crate) fn parse_from(bytes: &'a [u8], pos: usize, end: usize) -> Result<(Self, usize)> {
        let (tap_hdr, _) =
            bytes[pos..end]
                .split_first_chunk::<TAP_FIXED_LEN>()
                .ok_or(Error::BufferTooShort(
                    broadcast_core::error::BufferTooShort {
                        need: pos + TAP_FIXED_LEN,
                        have: end,
                        what: "BIOP Tap fixed fields",
                    },
                ))?;
        let id = crate::wire::be_u16(tap_hdr, TAP_ID_OFFSET, "Tap id")?;
        let use_ = crate::wire::be_u16(tap_hdr, TAP_USE_OFFSET, "Tap use")?;
        let association_tag =
            crate::wire::be_u16(tap_hdr, TAP_ASSOCIATION_OFFSET, "Tap association_tag")?;
        let selector_length = tap_hdr[TAP_SELECTOR_LENGTH_OFFSET] as usize;
        let data_start = pos + TAP_FIXED_LEN;
        if data_start + selector_length > end {
            return Err(Error::SectionLengthOverflow {
                declared: selector_length,
                available: end - data_start,
            });
        }
        let selector = &bytes[data_start..data_start + selector_length];
        Ok((
            Tap {
                id,
                use_,
                association_tag,
                selector,
            },
            data_start + selector_length,
        ))
    }

    pub(crate) fn serialize_into_buf(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "Tap")?;
        if self.selector.len() > u8::MAX as usize {
            return Err(Error::SectionLengthOverflow {
                declared: self.selector.len(),
                available: u8::MAX as usize,
            });
        }
        buf[TAP_ID_OFFSET..TAP_ID_OFFSET + TAP_ID_LEN].copy_from_slice(&self.id.to_be_bytes());
        buf[TAP_USE_OFFSET..TAP_USE_OFFSET + TAP_ID_LEN].copy_from_slice(&self.use_.to_be_bytes());
        buf[TAP_ASSOCIATION_OFFSET..TAP_ASSOCIATION_OFFSET + TAP_ID_LEN]
            .copy_from_slice(&self.association_tag.to_be_bytes());
        buf[TAP_SELECTOR_LENGTH_OFFSET] =
            broadcast_core::len::fit_u8(self.selector.len(), "self.selector")?;
        buf[TAP_FIXED_LEN..TAP_FIXED_LEN + self.selector.len()].copy_from_slice(self.selector);
        Ok(len)
    }
}

// ── ObjectLocation ────────────────────────────────────────────────────────────

/// BIOP::ObjectLocation — first mandatory liteComponent in the BIOP Profile Body.
/// TR 101 202 §4.7.3.2, Table 4.5.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ObjectLocation<'a> {
    /// `carouselId` — identifies the carousel delivering this object.
    pub carousel_id: u32,
    /// `moduleId` — module within the carousel.
    pub module_id: u16,
    /// `version.major` — always 1 for DVB.
    pub version_major: u8,
    /// `version.minor` — always 0 for DVB.
    pub version_minor: u8,
    /// `objectKey_data` — key for this object within the module.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub object_key: &'a [u8],
}

impl<'a> ObjectLocation<'a> {
    fn serialized_len(&self) -> usize {
        OBJECT_LOCATION_FIXED_LEN + self.object_key.len()
    }

    fn parse_from(bytes: &'a [u8], pos: usize, end: usize) -> Result<(Self, usize)> {
        let (ol_hdr, _) = bytes[pos..end]
            .split_first_chunk::<OBJECT_LOCATION_FIXED_LEN>()
            .ok_or(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort {
                    need: pos + OBJECT_LOCATION_FIXED_LEN,
                    have: end,
                    what: "BIOP ObjectLocation fixed fields",
                },
            ))?;
        let carousel_id =
            crate::wire::be_u32(ol_hdr, OL_CAROUSEL_ID_OFFSET, "ObjectLocation carousel_id")?;
        let module_id =
            crate::wire::be_u16(ol_hdr, OL_MODULE_ID_OFFSET, "ObjectLocation module_id")?;
        let version_major = ol_hdr[OL_VERSION_MAJOR_OFFSET];
        let version_minor = ol_hdr[OL_VERSION_MINOR_OFFSET];
        let object_key_length = ol_hdr[OL_OBJECT_KEY_LEN_OFFSET] as usize;
        let data_start = pos + OBJECT_LOCATION_FIXED_LEN;
        if data_start + object_key_length > end {
            return Err(Error::SectionLengthOverflow {
                declared: object_key_length,
                available: end - data_start,
            });
        }
        Ok((
            ObjectLocation {
                carousel_id,
                module_id,
                version_major,
                version_minor,
                object_key: &bytes[data_start..data_start + object_key_length],
            },
            data_start + object_key_length,
        ))
    }

    fn serialize_into_buf(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "ObjectLocation")?;
        if self.object_key.len() > u8::MAX as usize {
            return Err(Error::SectionLengthOverflow {
                declared: self.object_key.len(),
                available: u8::MAX as usize,
            });
        }
        buf[OL_CAROUSEL_ID_OFFSET..OL_CAROUSEL_ID_OFFSET + OL_CAROUSEL_ID_LEN]
            .copy_from_slice(&self.carousel_id.to_be_bytes());
        buf[OL_MODULE_ID_OFFSET..OL_MODULE_ID_OFFSET + OL_MODULE_ID_LEN]
            .copy_from_slice(&self.module_id.to_be_bytes());
        buf[OL_VERSION_MAJOR_OFFSET] = self.version_major;
        buf[OL_VERSION_MINOR_OFFSET] = self.version_minor;
        buf[OL_OBJECT_KEY_LEN_OFFSET] =
            broadcast_core::len::fit_u8(self.object_key.len(), "self.object_key")?;
        buf[OBJECT_LOCATION_FIXED_LEN..OBJECT_LOCATION_FIXED_LEN + self.object_key.len()]
            .copy_from_slice(self.object_key);
        Ok(len)
    }
}

// ── ConnBinder ────────────────────────────────────────────────────────────────

/// DSM::ConnBinder — second mandatory liteComponent in the BIOP Profile Body.
/// TR 101 202 §4.7.3.2, Table 4.5.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ConnBinder<'a> {
    /// Taps list.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub taps: Vec<Tap<'a>>,
}

impl<'a> ConnBinder<'a> {
    fn serialized_len(&self) -> usize {
        CONN_BINDER_FIXED_LEN + self.taps.iter().map(|t| t.serialized_len()).sum::<usize>()
    }

    fn parse_from(bytes: &'a [u8], pos: usize, end: usize) -> Result<(Self, usize)> {
        if pos + CONN_BINDER_FIXED_LEN > end {
            return Err(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort {
                    need: pos + CONN_BINDER_FIXED_LEN,
                    have: end,
                    what: "BIOP ConnBinder taps_count",
                },
            ));
        }
        let taps_count = bytes[pos] as usize;
        let mut cur = pos + CONN_BINDER_FIXED_LEN;
        let mut taps = Vec::with_capacity(taps_count.min(MAX_ENTRIES_PREALLOC));
        for _ in 0..taps_count {
            let (tap, next) = Tap::parse_from(bytes, cur, end)?;
            taps.push(tap);
            cur = next;
        }
        Ok((ConnBinder { taps }, cur))
    }

    fn serialize_into_buf(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "ConnBinder")?;
        if self.taps.len() > u8::MAX as usize {
            return Err(Error::SectionLengthOverflow {
                declared: self.taps.len(),
                available: u8::MAX as usize,
            });
        }
        buf[0] = broadcast_core::len::fit_u8(self.taps.len(), "self.taps")?;
        let mut pos = CONN_BINDER_FIXED_LEN;
        for tap in &self.taps {
            let written = tap.serialize_into_buf(&mut buf[pos..])?;
            pos += written;
        }
        Ok(len)
    }
}

// ── LiteComponent ─────────────────────────────────────────────────────────────

/// An unknown extra liteComponent in a profile body — tag + raw data.
/// TR 101 202 §4.7.3.2, Table 4.5 (extra components beyond ObjectLocation + ConnBinder).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct LiteComponent<'a> {
    /// `componentId_tag` (32-bit).
    pub tag: u32,
    /// Raw component data bytes.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub data: &'a [u8],
}

impl LiteComponent<'_> {
    fn serialized_len(&self) -> usize {
        COMPONENT_HEADER_LEN + self.data.len()
    }
}

// ── BiopProfileBody ───────────────────────────────────────────────────────────

/// BIOP Profile Body — decoded contents of a `TAG_BIOP` profile.
/// TR 101 202 §4.7.3.2, Table 4.5.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct BiopProfileBody<'a> {
    /// First mandatory component: BIOP::ObjectLocation.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub object_location: ObjectLocation<'a>,
    /// Second mandatory component: DSM::ConnBinder.
    pub conn_binder: ConnBinder<'a>,
    /// Extra liteComponents beyond the mandatory two (N−2).
    pub extra: Vec<LiteComponent<'a>>,
}

impl<'a> BiopProfileBody<'a> {
    /// Parse from profile_data bytes (after the 4+4 profileId_tag+length fields).
    fn parse_from(bytes: &'a [u8]) -> Result<Self> {
        let end = bytes.len();
        if end < BIOP_BODY_FIXED_LEN {
            return Err(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort {
                    need: BIOP_BODY_FIXED_LEN,
                    have: end,
                    what: "BIOP Profile Body fixed fields",
                },
            ));
        }
        let byte_order = bytes[0];
        if byte_order != BYTE_ORDER_BIG_ENDIAN {
            return Err(Error::InvalidValue(broadcast_core::error::InvalidValue {
                field: "profile_data_byte_order",
                value: u64::from(byte_order),
                reason: "must be 0x00 (big-endian)",
            }));
        }
        let lite_components_count = bytes[1] as usize;
        if lite_components_count < BIOP_MANDATORY_COMPONENTS {
            return Err(Error::ValueOutOfRange {
                field: "liteComponents_count",
                reason: "BIOP Profile Body must have at least 2 components (ObjectLocation + ConnBinder)",
            });
        }
        let mut pos = BIOP_BODY_FIXED_LEN;

        let (ch0, _) = bytes[pos..end]
            .split_first_chunk::<COMPONENT_HEADER_LEN>()
            .ok_or(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort {
                    need: pos + COMPONENT_HEADER_LEN,
                    have: end,
                    what: "BIOP ObjectLocation component header",
                },
            ))?;
        let comp0_tag = crate::wire::be_u32(ch0, COMPONENT_TAG_OFFSET, "componentId_tag")?;
        if comp0_tag != TAG_OBJECT_LOCATION {
            return Err(Error::InvalidValue(broadcast_core::error::InvalidValue {
                field: "componentId_tag[0]",
                value: u64::from(comp0_tag),
                reason: "first liteComponent must be TAG_ObjectLocation (0x49534F50)",
            }));
        }
        let comp0_len = ch0[COMPONENT_DATA_LEN_OFFSET] as usize;
        pos += COMPONENT_HEADER_LEN;
        let comp0_end = pos + comp0_len;
        if comp0_end > end {
            return Err(Error::SectionLengthOverflow {
                declared: comp0_len,
                available: end - pos,
            });
        }
        let (object_location, consumed) = ObjectLocation::parse_from(bytes, pos, comp0_end)?;
        // Reject slack inside `component_data_length` — a component whose
        // fixed fields + `objectKey_data` end before `comp0_end` (padding or
        // a vendor extension) would otherwise be silently dropped on
        // re-serialise (r02-W7).
        if consumed != comp0_end {
            return Err(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort {
                    need: comp0_end - consumed,
                    have: 0,
                    what: "BIOP ObjectLocation trailing bytes after objectKey_data",
                },
            ));
        }
        pos = comp0_end;

        // Second component: ConnBinder
        let (ch1, _) = bytes[pos..end]
            .split_first_chunk::<COMPONENT_HEADER_LEN>()
            .ok_or(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort {
                    need: pos + COMPONENT_HEADER_LEN,
                    have: end,
                    what: "BIOP ConnBinder component header",
                },
            ))?;
        let comp1_tag = crate::wire::be_u32(ch1, COMPONENT_TAG_OFFSET, "componentId_tag")?;
        if comp1_tag != TAG_CONN_BINDER {
            return Err(Error::InvalidValue(broadcast_core::error::InvalidValue {
                field: "componentId_tag[1]",
                value: u64::from(comp1_tag),
                reason: "second liteComponent must be TAG_ConnBinder (0x49534F40)",
            }));
        }
        let comp1_len = ch1[COMPONENT_DATA_LEN_OFFSET] as usize;
        pos += COMPONENT_HEADER_LEN;
        let comp1_end = pos + comp1_len;
        if comp1_end > end {
            return Err(Error::SectionLengthOverflow {
                declared: comp1_len,
                available: end - pos,
            });
        }
        let (conn_binder, consumed) = ConnBinder::parse_from(bytes, pos, comp1_end)?;
        // Reject slack inside `component_data_length` — a ConnBinder
        // component whose taps end before `comp1_end` would otherwise be
        // silently dropped on re-serialise (r02-W7).
        if consumed != comp1_end {
            return Err(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort {
                    need: comp1_end - consumed,
                    have: 0,
                    what: "BIOP ConnBinder trailing bytes after taps",
                },
            ));
        }
        pos = comp1_end;

        // Remaining extra components
        let extra_count = lite_components_count - BIOP_MANDATORY_COMPONENTS;
        let mut extra = Vec::with_capacity(extra_count.min(MAX_COMPONENT_PREALLOC));
        for _ in 0..extra_count {
            let (ch_ex, _) = bytes[pos..end]
                .split_first_chunk::<COMPONENT_HEADER_LEN>()
                .ok_or(Error::BufferTooShort(
                    broadcast_core::error::BufferTooShort {
                        need: pos + COMPONENT_HEADER_LEN,
                        have: end,
                        what: "BIOP extra liteComponent header",
                    },
                ))?;
            let tag = crate::wire::be_u32(ch_ex, COMPONENT_TAG_OFFSET, "componentId_tag")?;
            let data_len = ch_ex[COMPONENT_DATA_LEN_OFFSET] as usize;
            pos += COMPONENT_HEADER_LEN;
            if pos + data_len > end {
                return Err(Error::SectionLengthOverflow {
                    declared: data_len,
                    available: end - pos,
                });
            }
            extra.push(LiteComponent {
                tag,
                data: &bytes[pos..pos + data_len],
            });
            pos += data_len;
        }

        // Reject slack after the last liteComponent — `bytes` is already
        // the exact `profile_data` slice bounded by `profile_data_length`,
        // so anything left here would be silently dropped on re-serialise
        // (r02-W7).
        if pos != end {
            return Err(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort {
                    need: end - pos,
                    have: 0,
                    what: "BIOP Profile Body trailing bytes after liteComponents",
                },
            ));
        }

        Ok(BiopProfileBody {
            object_location,
            conn_binder,
            extra,
        })
    }

    fn serialized_len(&self) -> usize {
        let ol_len = self.object_location.serialized_len();
        let cb_len = self.conn_binder.serialized_len();
        let extra_len: usize = self.extra.iter().map(|c| c.serialized_len()).sum();
        BIOP_BODY_FIXED_LEN
            + COMPONENT_HEADER_LEN
            + ol_len
            + COMPONENT_HEADER_LEN
            + cb_len
            + extra_len
    }

    fn serialize_into_buf(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "BiopProfileBody")?;
        let total_components = BIOP_MANDATORY_COMPONENTS + self.extra.len();
        if total_components > u8::MAX as usize {
            return Err(Error::SectionLengthOverflow {
                declared: total_components,
                available: u8::MAX as usize,
            });
        }
        buf[0] = BYTE_ORDER_BIG_ENDIAN;
        buf[1] = total_components as u8;
        let mut pos = BIOP_BODY_FIXED_LEN;

        // ObjectLocation component
        let ol_data_len = self.object_location.serialized_len();
        if ol_data_len > u8::MAX as usize {
            return Err(Error::SectionLengthOverflow {
                declared: ol_data_len,
                available: u8::MAX as usize,
            });
        }
        buf[pos + COMPONENT_TAG_OFFSET..pos + COMPONENT_TAG_OFFSET + COMPONENT_TAG_LEN]
            .copy_from_slice(&TAG_OBJECT_LOCATION.to_be_bytes());
        buf[pos + COMPONENT_DATA_LEN_OFFSET] = ol_data_len as u8;
        pos += COMPONENT_HEADER_LEN;
        let written = self.object_location.serialize_into_buf(&mut buf[pos..])?;
        pos += written;

        // ConnBinder component
        let cb_data_len = self.conn_binder.serialized_len();
        if cb_data_len > u8::MAX as usize {
            return Err(Error::SectionLengthOverflow {
                declared: cb_data_len,
                available: u8::MAX as usize,
            });
        }
        buf[pos + COMPONENT_TAG_OFFSET..pos + COMPONENT_TAG_OFFSET + COMPONENT_TAG_LEN]
            .copy_from_slice(&TAG_CONN_BINDER.to_be_bytes());
        buf[pos + COMPONENT_DATA_LEN_OFFSET] = cb_data_len as u8;
        pos += COMPONENT_HEADER_LEN;
        let written = self.conn_binder.serialize_into_buf(&mut buf[pos..])?;
        pos += written;

        // Extra components
        for comp in &self.extra {
            let data_len = comp.data.len();
            if data_len > u8::MAX as usize {
                return Err(Error::SectionLengthOverflow {
                    declared: data_len,
                    available: u8::MAX as usize,
                });
            }
            buf[pos + COMPONENT_TAG_OFFSET..pos + COMPONENT_TAG_OFFSET + COMPONENT_TAG_LEN]
                .copy_from_slice(&comp.tag.to_be_bytes());
            buf[pos + COMPONENT_DATA_LEN_OFFSET] = data_len as u8;
            pos += COMPONENT_HEADER_LEN;
            buf[pos..pos + data_len].copy_from_slice(comp.data);
            pos += data_len;
        }

        Ok(len)
    }
}

// ── NsapAddress ───────────────────────────────────────────────────────────────

/// DVB Carousel NSAP Address — 20 bytes.  TR 101 202 §4.7.3.4, Table 4.8.
///
/// Fixed layout: AFI(1)=0x00, Type(1)=0x00, carouselId(4), specifierType(1)=0x01,
/// specifierData/IEEE OUI(3), tsid(2), onid(2), sid(2), reserved(4)=0xFFFFFFFF.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct NsapAddress {
    /// `carouselId` field.
    pub carousel_id: u32,
    /// `specifierData` — 3-byte IEEE OUI (e.g. DVB OUI).
    pub specifier_data: [u8; NSAP_SPECIFIER_DATA_LEN],
    /// `transport_stream_id`.
    pub transport_stream_id: u16,
    /// `original_network_id`.
    pub original_network_id: u16,
    /// `service_id` — equals MPEG-2 `program_number`.
    pub service_id: u16,
}

impl NsapAddress {
    /// Expected AFI value: 0x00 (NSAP for private use).
    const AFI: u8 = 0x00;
    /// Expected Type value: 0x00 (Object carousel NSAP address).
    const NSAP_TYPE: u8 = 0x00;
    /// Expected specifierType value: 0x01 (IEEE OUI).
    const SPECIFIER_TYPE: u8 = 0x01;
    /// Reserved field value: 0xFFFFFFFF.
    const RESERVED: u32 = 0xFFFF_FFFF;

    fn parse_from(bytes: &[u8], pos: usize) -> Result<Self> {
        let end = pos + NSAP_ADDRESS_LEN;
        let (nsap, _) = bytes
            .get(pos..)
            .and_then(|s| s.split_first_chunk::<NSAP_ADDRESS_LEN>())
            .ok_or(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort {
                    need: end,
                    have: bytes.len(),
                    what: "NSAP address (20 bytes)",
                },
            ))?;
        // AFI and Type are fixed per DVB profile; do not reject if they differ
        // (be tolerant, but documented).
        let carousel_id = crate::wire::be_u32(nsap, NSAP_CAROUSEL_ID_OFFSET, "NSAP carouselId")?;
        let mut specifier_data = [0u8; NSAP_SPECIFIER_DATA_LEN];
        specifier_data.copy_from_slice(
            &nsap[NSAP_SPECIFIER_DATA_OFFSET..NSAP_SPECIFIER_DATA_OFFSET + NSAP_SPECIFIER_DATA_LEN],
        );
        let transport_stream_id =
            crate::wire::be_u16(nsap, NSAP_TSID_OFFSET, "NSAP transport_stream_id")?;
        let original_network_id =
            crate::wire::be_u16(nsap, NSAP_ONID_OFFSET, "NSAP original_network_id")?;
        let service_id = crate::wire::be_u16(nsap, NSAP_SID_OFFSET, "NSAP service_id")?;
        // reserved nsap[16..20]
        Ok(NsapAddress {
            carousel_id,
            specifier_data,
            transport_stream_id,
            original_network_id,
            service_id,
        })
    }

    fn serialize_into_buf(&self, buf: &mut [u8]) -> Result<usize> {
        need_out(buf, NSAP_ADDRESS_LEN, "NsapAddress")?;
        buf[0] = Self::AFI;
        buf[1] = Self::NSAP_TYPE;
        buf[NSAP_CAROUSEL_ID_OFFSET..NSAP_CAROUSEL_ID_OFFSET + NSAP_CAROUSEL_ID_LEN]
            .copy_from_slice(&self.carousel_id.to_be_bytes());
        buf[NSAP_SPECIFIER_TYPE_OFFSET] = Self::SPECIFIER_TYPE;
        buf[NSAP_SPECIFIER_DATA_OFFSET..NSAP_SPECIFIER_DATA_OFFSET + NSAP_SPECIFIER_DATA_LEN]
            .copy_from_slice(&self.specifier_data);
        buf[NSAP_TSID_OFFSET..NSAP_TSID_OFFSET + NSAP_ID_LEN]
            .copy_from_slice(&self.transport_stream_id.to_be_bytes());
        buf[NSAP_ONID_OFFSET..NSAP_ONID_OFFSET + NSAP_ID_LEN]
            .copy_from_slice(&self.original_network_id.to_be_bytes());
        buf[NSAP_SID_OFFSET..NSAP_SID_OFFSET + NSAP_ID_LEN]
            .copy_from_slice(&self.service_id.to_be_bytes());
        buf[NSAP_RESERVED_OFFSET..NSAP_RESERVED_OFFSET + NSAP_RESERVED_LEN]
            .copy_from_slice(&Self::RESERVED.to_be_bytes());
        Ok(NSAP_ADDRESS_LEN)
    }
}

// ── NameComponent ─────────────────────────────────────────────────────────────

/// CosNaming name component — used in `ServiceLocation` path.
/// TR 101 202 §4.7.3.3, Table 4.7.  id and kind lengths are 32-bit.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct NameComponent<'a> {
    /// Component id bytes.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub id: &'a [u8],
    /// Component kind bytes — typically a 4-byte alias type_id.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub kind: &'a [u8],
}

impl<'a> NameComponent<'a> {
    /// Wire size for a CosNaming component (32-bit lengths).
    pub(crate) fn serialized_len_32bit(&self) -> usize {
        NAMING_FIELD_LEN + self.id.len() + NAMING_FIELD_LEN + self.kind.len()
    }

    /// Parse one CosNaming name component with 32-bit length prefixes.
    pub(crate) fn parse_32bit(bytes: &'a [u8], pos: usize, end: usize) -> Result<(Self, usize)> {
        let (bid, _) = bytes[pos..end]
            .split_first_chunk::<{ NAMING_FIELD_LEN }>()
            .ok_or(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort {
                    need: pos + NAMING_FIELD_LEN,
                    have: end,
                    what: "CosNaming id_length",
                },
            ))?;
        let id_start = pos + NAMING_FIELD_LEN;
        let id_range = super::span(id_start, u32::from_be_bytes(*bid), end)?;
        let id = &bytes[id_range.clone()];
        let kind_pos = id_range.end;
        let (bkind, _) = bytes[kind_pos..end]
            .split_first_chunk::<{ NAMING_FIELD_LEN }>()
            .ok_or(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort {
                    need: kind_pos + NAMING_FIELD_LEN,
                    have: end,
                    what: "CosNaming kind_length",
                },
            ))?;
        let kind_start = kind_pos + NAMING_FIELD_LEN;
        let kind_range = super::span(kind_start, u32::from_be_bytes(*bkind), end)?;
        let kind = &bytes[kind_range.clone()];
        Ok((NameComponent { id, kind }, kind_range.end))
    }

    /// Serialize one CosNaming name component with 32-bit length prefixes.
    pub(crate) fn serialize_32bit(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len_32bit();
        need_out(buf, len, "NameComponent")?;
        let id_len = broadcast_core::len::fit_u32(self.id.len(), "NameComponent id_length")?;
        buf[0..NAMING_FIELD_LEN].copy_from_slice(&id_len.to_be_bytes());
        buf[NAMING_FIELD_LEN..NAMING_FIELD_LEN + self.id.len()].copy_from_slice(self.id);
        let kind_pos = NAMING_FIELD_LEN + self.id.len();
        let kind_len = broadcast_core::len::fit_u32(self.kind.len(), "NameComponent kind_length")?;
        buf[kind_pos..kind_pos + NAMING_FIELD_LEN].copy_from_slice(&kind_len.to_be_bytes());
        buf[kind_pos + NAMING_FIELD_LEN..kind_pos + NAMING_FIELD_LEN + self.kind.len()]
            .copy_from_slice(self.kind);
        Ok(len)
    }

    /// Wire size for a DVB Directory BIOP name component (8-bit lengths).
    pub(crate) fn serialized_len_8bit(&self) -> usize {
        1 + self.id.len() + 1 + self.kind.len()
    }

    /// Parse one BIOP Directory name component with 8-bit length prefixes.
    pub(crate) fn parse_8bit(bytes: &'a [u8], pos: usize, end: usize) -> Result<(Self, usize)> {
        if pos + 1 > end {
            return Err(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort {
                    need: pos + 1,
                    have: end,
                    what: "BIOP NameComponent id_length (8-bit)",
                },
            ));
        }
        let id_len = bytes[pos] as usize;
        let id_start = pos + 1;
        if id_start + id_len > end {
            return Err(Error::SectionLengthOverflow {
                declared: id_len,
                available: end - id_start,
            });
        }
        let id = &bytes[id_start..id_start + id_len];
        let kind_pos = id_start + id_len;
        if kind_pos + 1 > end {
            return Err(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort {
                    need: kind_pos + 1,
                    have: end,
                    what: "BIOP NameComponent kind_length (8-bit)",
                },
            ));
        }
        let kind_len = bytes[kind_pos] as usize;
        let kind_start = kind_pos + 1;
        if kind_start + kind_len > end {
            return Err(Error::SectionLengthOverflow {
                declared: kind_len,
                available: end - kind_start,
            });
        }
        let kind = &bytes[kind_start..kind_start + kind_len];
        Ok((NameComponent { id, kind }, kind_start + kind_len))
    }

    /// Serialize one BIOP Directory name component with 8-bit length prefixes.
    pub(crate) fn serialize_8bit(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len_8bit();
        need_out(buf, len, "NameComponent")?;
        if self.id.len() > u8::MAX as usize {
            return Err(Error::SectionLengthOverflow {
                declared: self.id.len(),
                available: u8::MAX as usize,
            });
        }
        if self.kind.len() > u8::MAX as usize {
            return Err(Error::SectionLengthOverflow {
                declared: self.kind.len(),
                available: u8::MAX as usize,
            });
        }
        buf[0] = broadcast_core::len::fit_u8(self.id.len(), "self.id")?;
        buf[1..1 + self.id.len()].copy_from_slice(self.id);
        let kind_pos = 1 + self.id.len();
        buf[kind_pos] = broadcast_core::len::fit_u8(self.kind.len(), "self.kind")?;
        buf[kind_pos + 1..kind_pos + 1 + self.kind.len()].copy_from_slice(self.kind);
        Ok(len)
    }
}

// ── ServiceLocation ───────────────────────────────────────────────────────────

/// DSM::ServiceLocation — first mandatory component of Lite Options Profile Body.
/// TR 101 202 §4.7.3.3, Table 4.7.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ServiceLocation<'a> {
    /// DVB carousel NSAP address (always 20 bytes, serviceDomain_length=0x14).
    pub service_domain: NsapAddress,
    /// CosNaming path components (nameComponents_count, 32-bit-length fields).
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub path: Vec<NameComponent<'a>>,
    /// `InitialContext_data`.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub initial_context: &'a [u8],
}

impl<'a> ServiceLocation<'a> {
    fn serialized_len(&self) -> usize {
        SERVICE_DOMAIN_LEN_FIELD
            + NSAP_ADDRESS_LEN
            + NAMING_COUNT_LEN
            + self
                .path
                .iter()
                .map(|c| c.serialized_len_32bit())
                .sum::<usize>()
            + INITIAL_CONTEXT_LEN_FIELD
            + self.initial_context.len()
    }

    fn parse_from(bytes: &'a [u8], pos: usize, end: usize) -> Result<(Self, usize)> {
        if pos + SERVICE_DOMAIN_LEN_FIELD > end {
            return Err(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort {
                    need: pos + SERVICE_DOMAIN_LEN_FIELD,
                    have: end,
                    what: "ServiceLocation serviceDomain_length",
                },
            ));
        }
        let sd_len = bytes[pos] as usize;
        if sd_len != NSAP_ADDRESS_LEN {
            return Err(Error::ValueOutOfRange {
                field: "serviceDomain_length",
                reason: "DVB Carousel NSAP address must be exactly 20 bytes (0x14)",
            });
        }
        let sd_start = pos + SERVICE_DOMAIN_LEN_FIELD;
        if sd_start + NSAP_ADDRESS_LEN > end {
            return Err(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort {
                    need: sd_start + NSAP_ADDRESS_LEN,
                    have: end,
                    what: "ServiceLocation serviceDomain_data",
                },
            ));
        }
        let service_domain = NsapAddress::parse_from(bytes, sd_start)?;
        let mut cur = sd_start + NSAP_ADDRESS_LEN;

        let (bnc, _) = bytes[cur..end]
            .split_first_chunk::<{ NAMING_COUNT_LEN }>()
            .ok_or(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort {
                    need: cur + NAMING_COUNT_LEN,
                    have: end,
                    what: "ServiceLocation nameComponents_count",
                },
            ))?;
        let name_count = u32::from_be_bytes(*bnc) as usize;
        cur += NAMING_COUNT_LEN;
        let mut path = Vec::with_capacity(name_count.min(MAX_ENTRIES_PREALLOC));
        for _ in 0..name_count {
            let (nc, next) = NameComponent::parse_32bit(bytes, cur, end)?;
            path.push(nc);
            cur = next;
        }

        let (bic, _) = bytes[cur..end]
            .split_first_chunk::<{ INITIAL_CONTEXT_LEN_FIELD }>()
            .ok_or(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort {
                    need: cur + INITIAL_CONTEXT_LEN_FIELD,
                    have: end,
                    what: "ServiceLocation initialContext_length",
                },
            ))?;
        cur += INITIAL_CONTEXT_LEN_FIELD;
        let ic_range = super::span(cur, u32::from_be_bytes(*bic), end)?;
        let initial_context = &bytes[ic_range.clone()];
        cur = ic_range.end;
        Ok((
            ServiceLocation {
                service_domain,
                path,
                initial_context,
            },
            cur,
        ))
    }

    fn serialize_into_buf(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "ServiceLocation")?;
        buf[0] = NSAP_ADDRESS_LEN as u8; // serviceDomain_length = 0x14
        self.service_domain
            .serialize_into_buf(&mut buf[1..1 + NSAP_ADDRESS_LEN])?;
        let mut pos = SERVICE_DOMAIN_LEN_FIELD + NSAP_ADDRESS_LEN;
        let path_count =
            broadcast_core::len::fit_u32(self.path.len(), "ServiceLocation path count")?;
        buf[pos..pos + NAMING_COUNT_LEN].copy_from_slice(&path_count.to_be_bytes());
        pos += NAMING_COUNT_LEN;
        for nc in &self.path {
            let written = nc.serialize_32bit(&mut buf[pos..])?;
            pos += written;
        }
        let ic_len = self.initial_context.len();
        let ic_len_u32 = broadcast_core::len::fit_u32(ic_len, "initialContext_length")?;
        buf[pos..pos + INITIAL_CONTEXT_LEN_FIELD].copy_from_slice(&ic_len_u32.to_be_bytes());
        pos += INITIAL_CONTEXT_LEN_FIELD;
        buf[pos..pos + ic_len].copy_from_slice(self.initial_context);
        pos += ic_len;
        Ok(pos)
    }
}

// ── LiteOptionsProfileBody ────────────────────────────────────────────────────

/// Lite Options Profile Body — decoded contents of a `TAG_LITE_OPTIONS` profile.
/// TR 101 202 §4.7.3.3, Table 4.7.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct LiteOptionsProfileBody<'a> {
    /// First mandatory component: DSM::ServiceLocation.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub service_location: ServiceLocation<'a>,
    /// Extra components beyond the mandatory one (tag + raw data, 8-bit length prefix).
    pub extra: Vec<LiteComponent<'a>>,
}

impl<'a> LiteOptionsProfileBody<'a> {
    fn parse_from(bytes: &'a [u8]) -> Result<Self> {
        let end = bytes.len();
        if end < LITE_OPTIONS_BODY_FIXED_LEN {
            return Err(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort {
                    need: LITE_OPTIONS_BODY_FIXED_LEN,
                    have: end,
                    what: "LiteOptions Profile Body fixed fields",
                },
            ));
        }
        let byte_order = bytes[0];
        if byte_order != BYTE_ORDER_BIG_ENDIAN {
            return Err(Error::InvalidValue(broadcast_core::error::InvalidValue {
                field: "profile_data_byte_order (LiteOptions)",
                value: u64::from(byte_order),
                reason: "must be 0x00 (big-endian)",
            }));
        }
        let component_count = bytes[1] as usize;
        if component_count < 1 {
            return Err(Error::ValueOutOfRange {
                field: "component_count (LiteOptions)",
                reason: "must have at least 1 component (ServiceLocation)",
            });
        }
        let mut pos = LITE_OPTIONS_BODY_FIXED_LEN;

        // First component: ServiceLocation (32-bit component_data_length)
        let (slch, _) = bytes[pos..end]
            .split_first_chunk::<SERVICE_LOCATION_COMP_HEADER_LEN>()
            .ok_or(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort {
                    need: pos + SERVICE_LOCATION_COMP_HEADER_LEN,
                    have: end,
                    what: "LiteOptions ServiceLocation component header",
                },
            ))?;
        let comp0_tag = crate::wire::be_u32(slch, SERVICE_LOCATION_TAG_OFFSET, "componentId_tag")?;
        if comp0_tag != TAG_SERVICE_LOCATION {
            return Err(Error::InvalidValue(broadcast_core::error::InvalidValue {
                field: "componentId_tag[0] (LiteOptions)",
                value: u64::from(comp0_tag),
                reason: "first component must be TAG_ServiceLocation (0x49534F46)",
            }));
        }
        let comp0_len_wire = crate::wire::be_u32(
            slch,
            SERVICE_LOCATION_DATA_LEN_OFFSET,
            "component_data_length",
        )?;
        pos += SERVICE_LOCATION_COMP_HEADER_LEN;
        let comp0_end = super::span(pos, comp0_len_wire, end)?.end;
        let (service_location, consumed) = ServiceLocation::parse_from(bytes, pos, comp0_end)?;
        // Reject slack inside `component_data_length` (r02-W7), matching
        // `BiopProfileBody`'s ObjectLocation/ConnBinder components above.
        if consumed != comp0_end {
            return Err(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort {
                    need: comp0_end - consumed,
                    have: 0,
                    what: "LiteOptions ServiceLocation trailing bytes",
                },
            ));
        }
        pos = comp0_end;

        // Extra components (8-bit length)
        let extra_count = component_count - 1;
        let mut extra = Vec::with_capacity(extra_count.min(MAX_COMPONENT_PREALLOC));
        for _ in 0..extra_count {
            let (ech, _) = bytes[pos..end]
                .split_first_chunk::<COMPONENT_HEADER_LEN>()
                .ok_or(Error::BufferTooShort(
                    broadcast_core::error::BufferTooShort {
                        need: pos + COMPONENT_HEADER_LEN,
                        have: end,
                        what: "LiteOptions extra component header",
                    },
                ))?;
            let tag = crate::wire::be_u32(ech, COMPONENT_TAG_OFFSET, "componentId_tag")?;
            let data_len = ech[COMPONENT_DATA_LEN_OFFSET] as usize;
            pos += COMPONENT_HEADER_LEN;
            if pos + data_len > end {
                return Err(Error::SectionLengthOverflow {
                    declared: data_len,
                    available: end - pos,
                });
            }
            extra.push(LiteComponent {
                tag,
                data: &bytes[pos..pos + data_len],
            });
            pos += data_len;
        }

        // Reject slack after the last liteComponent (r02-W7).
        if pos != end {
            return Err(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort {
                    need: end - pos,
                    have: 0,
                    what: "LiteOptions Profile Body trailing bytes after liteComponents",
                },
            ));
        }

        Ok(LiteOptionsProfileBody {
            service_location,
            extra,
        })
    }

    fn serialized_len(&self) -> usize {
        let sl_data_len = self.service_location.serialized_len();
        let extra_len: usize = self.extra.iter().map(|c| c.serialized_len()).sum();
        LITE_OPTIONS_BODY_FIXED_LEN + SERVICE_LOCATION_COMP_HEADER_LEN + sl_data_len + extra_len
    }

    fn serialize_into_buf(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "LiteOptionsProfileBody")?;
        let total_components = 1 + self.extra.len();
        if total_components > u8::MAX as usize {
            return Err(Error::SectionLengthOverflow {
                declared: total_components,
                available: u8::MAX as usize,
            });
        }
        buf[0] = BYTE_ORDER_BIG_ENDIAN;
        buf[1] = total_components as u8;
        let mut pos = LITE_OPTIONS_BODY_FIXED_LEN;

        // ServiceLocation component (32-bit data length)
        let sl_data_len = broadcast_core::len::fit_u32(
            self.service_location.serialized_len(),
            "ServiceLocation data length",
        )?;
        buf[pos + SERVICE_LOCATION_TAG_OFFSET
            ..pos + SERVICE_LOCATION_TAG_OFFSET + SERVICE_LOCATION_TAG_LEN]
            .copy_from_slice(&TAG_SERVICE_LOCATION.to_be_bytes());
        buf[pos + SERVICE_LOCATION_DATA_LEN_OFFSET
            ..pos + SERVICE_LOCATION_DATA_LEN_OFFSET + U32_LEN]
            .copy_from_slice(&sl_data_len.to_be_bytes());
        pos += SERVICE_LOCATION_COMP_HEADER_LEN;
        let written = self.service_location.serialize_into_buf(&mut buf[pos..])?;
        pos += written;

        // Extra components (8-bit data length)
        for comp in &self.extra {
            let data_len = comp.data.len();
            if data_len > u8::MAX as usize {
                return Err(Error::SectionLengthOverflow {
                    declared: data_len,
                    available: u8::MAX as usize,
                });
            }
            buf[pos + COMPONENT_TAG_OFFSET..pos + COMPONENT_TAG_OFFSET + COMPONENT_TAG_LEN]
                .copy_from_slice(&comp.tag.to_be_bytes());
            buf[pos + COMPONENT_DATA_LEN_OFFSET] = data_len as u8;
            pos += COMPONENT_HEADER_LEN;
            buf[pos..pos + data_len].copy_from_slice(comp.data);
            pos += data_len;
        }

        Ok(len)
    }
}

// ── TaggedProfile ─────────────────────────────────────────────────────────────

/// A tagged profile entry in an `IOP::IOR`.
/// TR 101 202 §4.7.3, Table 4.3.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum TaggedProfile<'a> {
    /// `TAG_BIOP` (0x49534F06) — BIOP Profile Body.
    Biop(BiopProfileBody<'a>),
    /// `TAG_LITE_OPTIONS` (0x49534F05) — Lite Options Profile Body.
    LiteOptions(LiteOptionsProfileBody<'a>),
    /// Any other `profileId_tag`.
    Unknown {
        /// The raw `profileId_tag` value.
        tag: u32,
        /// Raw `profile_data` bytes.
        #[cfg_attr(feature = "serde", serde(borrow))]
        data: &'a [u8],
    },
}

impl TaggedProfile<'_> {
    fn serialized_len(&self) -> usize {
        let data_len = match self {
            Self::Biop(b) => b.serialized_len(),
            Self::LiteOptions(l) => l.serialized_len(),
            Self::Unknown { data, .. } => data.len(),
        };
        PROFILE_HEADER_LEN + data_len
    }

    fn serialize_into_buf(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "TaggedProfile")?;
        let (tag, data_len) = match self {
            Self::Biop(b) => (TAG_BIOP, b.serialized_len()),
            Self::LiteOptions(l) => (TAG_LITE_OPTIONS, l.serialized_len()),
            Self::Unknown { tag, data } => (*tag, data.len()),
        };
        let data_len_u32 = broadcast_core::len::fit_u32(data_len, "TaggedProfile data length")?;
        buf[0..4].copy_from_slice(&tag.to_be_bytes());
        buf[4..8].copy_from_slice(&data_len_u32.to_be_bytes());
        let pos = PROFILE_HEADER_LEN;
        match self {
            Self::Biop(b) => {
                b.serialize_into_buf(&mut buf[pos..])?;
            }
            Self::LiteOptions(l) => {
                l.serialize_into_buf(&mut buf[pos..])?;
            }
            Self::Unknown { data, .. } => {
                buf[pos..pos + data.len()].copy_from_slice(data);
            }
        }
        Ok(len)
    }
}

// ── Ior ───────────────────────────────────────────────────────────────────────

/// `IOP::IOR` — Interoperable Object Reference.
/// TR 101 202 §4.7.3.1, Table 4.3.
///
/// Carries the `type_id` (object kind) and one or more tagged profiles that
/// describe where to find the object in the carousel.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Ior<'a> {
    /// `type_id` bytes — DVB: always a 4-byte alias (see [`ObjectKind`]).
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub type_id: &'a [u8],
    /// One or more tagged profiles.  The first must be BIOP or LiteOptions.
    pub profiles: Vec<TaggedProfile<'a>>,
}

impl<'a> Ior<'a> {
    /// Decode the `type_id` as an [`ObjectKind`].
    pub fn object_kind(&self) -> ObjectKind {
        if self.type_id.len() == OBJECT_KIND_LEN {
            let mut arr = [0u8; OBJECT_KIND_LEN];
            arr.copy_from_slice(self.type_id);
            ObjectKind::from_bytes(arr)
        } else {
            ObjectKind::Unknown([0; OBJECT_KIND_LEN])
        }
    }

    /// Return the first BIOP Profile Body from this IOR, if present.
    pub fn biop_profile(&self) -> Option<&BiopProfileBody<'a>> {
        for p in &self.profiles {
            if let TaggedProfile::Biop(b) = p {
                return Some(b);
            }
        }
        None
    }
}

impl<'a> Ior<'a> {}

impl<'a> ParsePrefix<'a> for Ior<'a> {
    type Error = Error;

    /// Parse an IOR from the *front* of `bytes`, returning the number of
    /// bytes actually consumed — unlike [`Parse::parse`], `bytes` may
    /// legitimately extend past the end of the IOR (a caller such as
    /// [`super::message::Binding`] embeds an IOR followed by more fields and
    /// has no separate length prefix for it). Used instead of
    /// `ior.serialized_len()` as a post-hoc stand-in for "bytes consumed"
    /// (r02-W7): that stand-in is only correct if the parsed IOR's own
    /// wire form has no internal slack, which nothing enforced before this
    /// fix made every profile body strict.
    fn parse_prefix(bytes: &'a [u8]) -> Result<(Self, usize)> {
        let end = bytes.len();
        let (ior_hdr, _) =
            bytes
                .split_first_chunk::<IOR_FIXED_LEN>()
                .ok_or(Error::BufferTooShort(
                    broadcast_core::error::BufferTooShort {
                        need: IOR_FIXED_LEN,
                        have: end,
                        what: "IOP::IOR fixed fields",
                    },
                ))?;
        let type_id_length_wire = crate::wire::be_u32(ior_hdr, 0, "IOR type_id_length")?;
        // DVB: only alias type_ids (N%4==0); reject non-conformant.
        if !(type_id_length_wire as usize).is_multiple_of(OBJECT_KIND_LEN) {
            return Err(Error::ValueOutOfRange {
                field: "IOR.type_id_length",
                reason: concat!(
                    "type_id_length must be a multiple of 4 (DVB alias type_ids only — ",
                    "non-aligned type_ids are not supported per TR 101 202 §4.7.3.1)",
                ),
            });
        }
        let type_id_range = super::span(IOR_TYPE_ID_LENGTH_LEN, type_id_length_wire, end)?;
        let type_id = &bytes[type_id_range.clone()];
        let mut pos = type_id_range.end;

        let (bpc, _) = bytes[pos..end]
            .split_first_chunk::<{ IOR_PROFILES_COUNT_LEN }>()
            .ok_or(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort {
                    need: pos + IOR_PROFILES_COUNT_LEN,
                    have: end,
                    what: "IOR taggedProfiles_count",
                },
            ))?;
        let profiles_count = u32::from_be_bytes(*bpc) as usize;
        pos += IOR_PROFILES_COUNT_LEN;

        let mut profiles = Vec::with_capacity(profiles_count.min(MAX_COMPONENT_PREALLOC));
        for _ in 0..profiles_count {
            let (phdr, _) = bytes[pos..end]
                .split_first_chunk::<PROFILE_HEADER_LEN>()
                .ok_or(Error::BufferTooShort(
                    broadcast_core::error::BufferTooShort {
                        need: pos + PROFILE_HEADER_LEN,
                        have: end,
                        what: "TaggedProfile header",
                    },
                ))?;
            let tag = crate::wire::be_u32(phdr, PROFILE_TAG_OFFSET, "profileId_tag")?;
            let data_len_wire =
                crate::wire::be_u32(phdr, PROFILE_DATA_LEN_OFFSET, "profile_data_length")?;
            pos += PROFILE_HEADER_LEN;
            let data_range = super::span(pos, data_len_wire, end)?;
            let profile_data = &bytes[data_range.clone()];
            let profile = match tag {
                TAG_BIOP => TaggedProfile::Biop(BiopProfileBody::parse_from(profile_data)?),
                TAG_LITE_OPTIONS => {
                    TaggedProfile::LiteOptions(LiteOptionsProfileBody::parse_from(profile_data)?)
                }
                _ => TaggedProfile::Unknown {
                    tag,
                    data: profile_data,
                },
            };
            profiles.push(profile);
            pos = data_range.end;
        }

        Ok((Ior { type_id, profiles }, pos))
    }
}

impl<'a> Parse<'a> for Ior<'a> {
    type Error = crate::error::Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (ior, pos) = Self::parse_prefix(bytes)?;
        if pos != bytes.len() {
            return Err(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort {
                    need: bytes.len() - pos,
                    have: 0,
                    what: "IOP::IOR trailing bytes after taggedProfiles",
                },
            ));
        }
        Ok(ior)
    }
}

impl Serialize for Ior<'_> {
    type Error = crate::error::Error;

    fn serialized_len(&self) -> usize {
        let type_id_len = self.type_id.len();
        let profiles_len: usize = self.profiles.iter().map(|p| p.serialized_len()).sum();
        IOR_TYPE_ID_LENGTH_LEN + type_id_len + IOR_PROFILES_COUNT_LEN + profiles_len
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "Ior")?;
        if !self.type_id.len().is_multiple_of(OBJECT_KIND_LEN) {
            return Err(Error::ValueOutOfRange {
                field: "IOR.type_id_length",
                reason: "type_id_length must be a multiple of 4 (DVB alias type_ids only)",
            });
        }
        let type_id_len = broadcast_core::len::fit_u32(self.type_id.len(), "IOR type_id_length")?;
        buf[0..IOR_TYPE_ID_LENGTH_LEN].copy_from_slice(&type_id_len.to_be_bytes());
        buf[IOR_TYPE_ID_LENGTH_LEN..IOR_TYPE_ID_LENGTH_LEN + self.type_id.len()]
            .copy_from_slice(self.type_id);
        let mut pos = IOR_TYPE_ID_LENGTH_LEN + self.type_id.len();
        let profiles_count =
            broadcast_core::len::fit_u32(self.profiles.len(), "IOR taggedProfiles_count")?;
        buf[pos..pos + IOR_PROFILES_COUNT_LEN].copy_from_slice(&profiles_count.to_be_bytes());
        pos += IOR_PROFILES_COUNT_LEN;
        for profile in &self.profiles {
            let written = profile.serialize_into_buf(&mut buf[pos..])?;
            pos += written;
        }
        Ok(len)
    }
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use broadcast_core::Parse;

    fn sample_ior() -> Vec<u8> {
        // IOR for a ServiceGateway object in the m6 fixture format:
        // type_id = "srg\0", 1 profile TAG_BIOP
        // ObjectLocation: carousel_id=0xAB, module_id=1, v1.0, key=[0x01]
        // ConnBinder: 1 tap, use=0x0016, assoc=0x47, selector=[0x00,0x01,0x80,0x00,0x00,0x02,0xFF,0xFF,0xFF,0xFF]
        #[rustfmt::skip]
        let bytes: &[u8] = &[
            // type_id_length=4
            0x00, 0x00, 0x00, 0x04,
            // type_id = "srg\0"
            0x73, 0x72, 0x67, 0x00,
            // taggedProfiles_count=1
            0x00, 0x00, 0x00, 0x01,
            // profileId_tag = TAG_BIOP
            0x49, 0x53, 0x4F, 0x06,
            // profile_data_length = 40
            0x00, 0x00, 0x00, 0x28,
            // byte_order=0, liteComponents_count=2
            0x00, 0x02,
            // ObjectLocation: tag(4)+len(1)
            0x49, 0x53, 0x4F, 0x50,  0x0A,
            // carouselId=0xAB, moduleId=1, v1.0, key_len=1, key=0x01
            0x00, 0x00, 0x00, 0xAB,  0x00, 0x01,  0x01, 0x00,  0x01,  0x01,
            // ConnBinder: tag(4)+len(1)
            0x49, 0x53, 0x4F, 0x40,  0x12,
            // taps_count=1, tap: id=0, use=0x0016, assoc=0x47, sel_len=10, selector
            0x01,  0x00, 0x00,  0x00, 0x16,  0x00, 0x47,  0x0A,
            0x00, 0x01, 0x80, 0x00, 0x00, 0x02, 0xFF, 0xFF, 0xFF, 0xFF,
        ];
        bytes.to_vec()
    }

    #[test]
    fn ior_round_trip() {
        let raw = sample_ior();
        let ior = Ior::parse(&raw).unwrap();
        let mut out = vec![0u8; ior.serialized_len()];
        ior.serialize_into(&mut out).unwrap();
        assert_eq!(out, raw, "IOR round-trip byte-exact");
    }

    /// Regression for r02-W7: a BIOP ObjectLocation component whose
    /// `component_data_length` is one byte longer than its fixed fields +
    /// `objectKey_data` (padding, or a vendor extension) must be rejected —
    /// previously the slack byte was silently dropped and every later field
    /// in the enclosing structure would misparse.
    #[test]
    fn biop_profile_body_rejects_object_location_component_slack() {
        let mut bytes: Vec<u8> = vec![BYTE_ORDER_BIG_ENDIAN, 0x02]; // liteComponents_count=2
        bytes.extend_from_slice(&TAG_OBJECT_LOCATION.to_be_bytes());
        bytes.push(0x0B); // comp0_len = 11: one byte more than the 10 below
        bytes.extend_from_slice(&[0x00, 0x00, 0x00, 0xAB, 0x00, 0x01, 0x01, 0x00, 0x01, 0x01]); // 10 bytes: fixed(9) + key(1)
        bytes.push(0xFF); // the declared slack byte
        bytes.extend_from_slice(&TAG_CONN_BINDER.to_be_bytes());
        bytes.push(0x01); // comp1_len = 1
        bytes.push(0x00); // taps_count = 0

        let err = BiopProfileBody::parse_from(&bytes).unwrap_err();
        assert!(
            matches!(&err, Error::BufferTooShort(broadcast_core::error::BufferTooShort { what, .. }) if what.contains("ObjectLocation trailing")),
            "expected ObjectLocation trailing-bytes error, got {err:?}"
        );
    }

    /// Regression for r02-W7: an `Ior::parse` whose `taggedProfiles` end
    /// before the end of the input must be rejected, not silently accepted
    /// with the trailing bytes dropped.
    #[test]
    fn ior_parse_rejects_trailing_bytes() {
        let mut raw = sample_ior();
        raw.push(0xEE);
        let err = Ior::parse(&raw).unwrap_err();
        assert!(
            matches!(&err, Error::BufferTooShort(broadcast_core::error::BufferTooShort { what, .. }) if what.contains("IOR trailing bytes")),
            "expected IOR trailing-bytes error, got {err:?}"
        );
        // `parse_at` on the other hand accepts it and reports the true
        // consumed length, for a caller (Binding/ServiceGatewayInfo) that
        // has more fields following the IOR.
        let (ior, consumed) = Ior::parse_prefix(&raw).unwrap();
        assert_eq!(consumed, raw.len() - 1);
        assert_eq!(ior.type_id, b"srg\0");
    }

    #[test]
    fn ior_byte_anchor_m6_sgw() {
        let raw = sample_ior();
        let ior = Ior::parse(&raw).unwrap();

        assert_eq!(ior.type_id, b"srg\0");
        assert_eq!(ior.object_kind(), ObjectKind::ServiceGateway);
        assert_eq!(ior.profiles.len(), 1);

        let bp = ior.biop_profile().unwrap();
        assert_eq!(bp.object_location.carousel_id, 0xAB);
        assert_eq!(bp.object_location.module_id, 1);
        assert_eq!(bp.object_location.version_major, 1);
        assert_eq!(bp.object_location.version_minor, 0);
        assert_eq!(bp.object_location.object_key, &[0x01]);

        assert_eq!(bp.conn_binder.taps.len(), 1);
        let tap = &bp.conn_binder.taps[0];
        assert_eq!(tap.id, 0);
        assert_eq!(tap.use_, 0x0016);
        assert_eq!(tap.association_tag, 0x47);
        assert_eq!(
            tap.selector,
            &[0x00, 0x01, 0x80, 0x00, 0x00, 0x02, 0xFF, 0xFF, 0xFF, 0xFF]
        );
        assert_eq!(tap.transaction_id(), Some(0x80000002));
        assert_eq!(tap.timeout(), Some(0xFFFFFFFF));
    }

    #[test]
    fn ior_rejects_non_aligned_type_id() {
        // type_id_length = 3 (not a multiple of 4)
        let bytes: &[u8] = &[
            0x00, 0x00, 0x00, 0x03, 0x64, 0x69, 0x72, 0x00, 0x00, 0x00, 0x00,
        ];
        assert!(matches!(
            Ior::parse(bytes).unwrap_err(),
            crate::error::Error::ValueOutOfRange {
                field: "IOR.type_id_length",
                ..
            }
        ));
    }

    #[test]
    fn object_kind_roundtrip() {
        let kinds = [
            ObjectKind::Directory,
            ObjectKind::File,
            ObjectKind::Stream,
            ObjectKind::ServiceGateway,
            ObjectKind::StreamEvent,
            ObjectKind::Unknown([0x01, 0x02, 0x03, 0x04]),
        ];
        for k in &kinds {
            let b = k.to_bytes();
            assert_eq!(ObjectKind::from_bytes(b), *k);
        }
    }

    #[cfg(feature = "serde")]
    #[test]
    fn ior_serde_round_trip() {
        let raw = sample_ior();
        let ior = Ior::parse(&raw).unwrap();
        let json = serde_json::to_string(&ior).unwrap();
        // type_id is serialized as byte array; carousel_id is a field in ObjectLocation
        assert!(
            json.contains("carousel_id"),
            "JSON must contain carousel_id field"
        );
        assert!(
            json.contains("\"Biop\""),
            "JSON must contain Biop profile variant"
        );
    }

    // ── 32-bit wire-length overflow guards ───────────────────────────────────
    //
    // `type_id_length`, `profile_data_length`, CosNaming `id_length`/
    // `kind_length`, `initialContext_length` and the LiteOptions
    // ServiceLocation component's data length are all 32-bit wire fields
    // added to a cursor position. On a 32-bit target `cur + 0xFFFF_FFFF` can
    // wrap `usize` instead of exceeding it, defeating the `> end` guard. On
    // this (64-bit) host the addition itself cannot wrap, so these
    // assertions already held pre-fix too — they pin the "returns Err, never
    // panics" contract so `super::span` cannot regress back to unchecked
    // arithmetic.

    #[test]
    fn ior_type_id_length_overflow_errors() {
        let mut raw = sample_ior();
        // type_id_length must stay a multiple of 4 to reach the overflow
        // guard rather than the earlier `ValueOutOfRange` alignment check;
        // 0xFFFF_FFFC (4294967292) is a multiple of 4.
        raw[0..4].copy_from_slice(&0xFFFF_FFFCu32.to_be_bytes());
        assert_eq!(
            Ior::parse(&raw).err(),
            Some(crate::error::Error::SectionLengthOverflow {
                declared: 4294967292,
                available: 56
            }),
            "type_id_length=0xFFFFFFFC must return Err, not panic"
        );
    }

    #[test]
    fn ior_profile_data_length_overflow_errors() {
        let mut raw = sample_ior();
        // profile_data_length (originally 0x00000028) at byte offset 16,
        // after type_id_length(4)+type_id(4)+taggedProfiles_count(4)+profileId_tag(4).
        assert_eq!(&raw[16..20], &[0x00, 0x00, 0x00, 0x28]);
        raw[16..20].copy_from_slice(&0xFFFF_FFFFu32.to_be_bytes());
        assert_eq!(
            Ior::parse(&raw).err(),
            Some(crate::error::Error::SectionLengthOverflow {
                declared: 4294967295,
                available: 40
            }),
            "profile_data_length=0xFFFFFFFF must return Err, not panic"
        );
    }

    #[test]
    fn name_component_32bit_oversized_id_length_errors() {
        // id_length = 0xFFFFFFFF; far too little data follows.
        let bytes: &[u8] = &[0xFF, 0xFF, 0xFF, 0xFF, 0x00, 0x00, 0x00, 0x00];
        let end = bytes.len();
        assert_eq!(
            NameComponent::parse_32bit(bytes, 0, end).err(),
            Some(crate::error::Error::SectionLengthOverflow {
                declared: 4294967295,
                available: 4
            }),
            "CosNaming id_length=0xFFFFFFFF must return Err, not panic"
        );
    }

    #[test]
    fn name_component_32bit_oversized_kind_length_errors() {
        // id_length = 0 (empty id), then kind_length = 0xFFFFFFFF.
        let bytes: &[u8] = &[
            0x00, 0x00, 0x00, 0x00, // id_length = 0
            0xFF, 0xFF, 0xFF, 0xFF, // kind_length = 0xFFFFFFFF
        ];
        let end = bytes.len();
        assert_eq!(
            NameComponent::parse_32bit(bytes, 0, end).err(),
            Some(crate::error::Error::SectionLengthOverflow {
                declared: 4294967295,
                available: 0
            }),
            "CosNaming kind_length=0xFFFFFFFF must return Err, not panic"
        );
    }

    #[test]
    fn service_location_oversized_initial_context_length_errors() {
        let mut bytes = vec![0x14u8]; // serviceDomain_length = 20
        bytes.extend_from_slice(&[0u8; NSAP_ADDRESS_LEN]); // NSAP address (tolerant of content)
        bytes.extend_from_slice(&0u32.to_be_bytes()); // nameComponents_count = 0
        bytes.extend_from_slice(&0xFFFF_FFFFu32.to_be_bytes()); // initialContext_length
        let end = bytes.len();
        assert_eq!(
            ServiceLocation::parse_from(&bytes, 0, end).err(),
            Some(crate::error::Error::SectionLengthOverflow {
                declared: 4294967295,
                available: 0
            }),
            "initialContext_length=0xFFFFFFFF must return Err, not panic"
        );
    }

    #[test]
    fn lite_options_profile_body_oversized_service_location_length_errors() {
        let mut bytes = vec![0x00u8, 0x01]; // byte_order=0, component_count=1
        bytes.extend_from_slice(&TAG_SERVICE_LOCATION.to_be_bytes());
        bytes.extend_from_slice(&0xFFFF_FFFFu32.to_be_bytes()); // component_data_length
        assert_eq!(
            LiteOptionsProfileBody::parse_from(&bytes).err(),
            Some(crate::error::Error::SectionLengthOverflow {
                declared: 4294967295,
                available: 0
            }),
            "ServiceLocation component_data_length=0xFFFFFFFF must return Err, not panic"
        );
    }
}
