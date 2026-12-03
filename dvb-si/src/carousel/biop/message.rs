//! BIOP message types and `ModuleInfo` / `ServiceGatewayInfo` wire structures.
//!
//! All wire layouts from `private/specs-verified/dvb/dvb-si/text/iso_13818_6/` (ETSI TR 101 202
//! §4.7.4–4.7.5; see `4_9-biopdirectorymessage-syntax.md`,
//! `4_10-biopfilemessage-syntax.md`, `4_11-biopstreammessage-syntax.md`,
//! `4_13-biopstreameventmessage-syntax.md`,
//! `4_14-biopmoduleinfo-syntax-the-dii-moduleinfobytes.md`,
//! `4_15-biopservicegatewayinfo-syntax-the-dsi-privatedata.md`).
//!
//! # Key entry points
//!
//! - [`BiopMessage::parse_prefix`] — parse one BIOP message from a slice, returning the
//!   message and the number of bytes consumed (use to walk a module buffer).
//! - [`ModuleInfo::parse`] — parse the DII `moduleInfoBytes` (Table 4.14).
//! - [`ServiceGatewayInfo::parse`] — parse the DSI `privateData` (Table 4.15).

use alloc::vec;
use alloc::vec::Vec;
#[cfg(feature = "flate2")]
use broadcast_common::bounded::Limit;
use broadcast_core::len::need_out;

use super::{
    BINDING_NCONTEXT, BINDING_NOBJECT, BIOP_MAGIC, BIOP_VERSION_MAJOR, BIOP_VERSION_MINOR,
    BYTE_ORDER_BIG_ENDIAN,
    ior::{Ior, NameComponent, Tap},
};
pub use crate::descriptors::carousel::CompressedModuleDescriptor;
use crate::descriptors::carousel::{AnyCarouselDescriptor, CarouselDescriptorLoop};
use crate::error::{Error, Result};
use broadcast_core::{Parse, ParsePrefix, Serialize};

/// Binding type — TR 101 202 §4.7.4.1, Table 4.9
/// (`private/specs-verified/dvb/dvb-si/text/iso_13818_6/4_9-biopdirectorymessage-syntax.md`).
///
/// Indicates whether a BIOP binding names a non-directory/gateway object
/// (`nobject`) or a directory or service gateway (`ncontext`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum BindingType {
    /// `0x01` — name bound to a non-Directory/ServiceGateway object (`nobject`).
    NObject,
    /// `0x02` — name bound to a Directory or ServiceGateway (`ncontext`).
    NContext,
    /// Reserved/unallocated wire value, preserved verbatim for round-trip.
    Reserved(u8),
}

impl BindingType {
    #[must_use]
    /// Creates a value from a wire byte, preserving every possible byte value for
    /// lossless round-trip.
    pub fn from_u8(v: u8) -> Self {
        match v {
            BINDING_NOBJECT => Self::NObject,
            BINDING_NCONTEXT => Self::NContext,
            v => Self::Reserved(v),
        }
    }

    #[must_use]
    /// Returns the wire byte for this value.
    pub const fn to_u8(self) -> u8 {
        match self {
            Self::NObject => BINDING_NOBJECT,
            Self::NContext => BINDING_NCONTEXT,
            Self::Reserved(v) => v,
        }
    }

    #[must_use]
    /// Returns the spec token for this value.
    pub fn name(self) -> &'static str {
        match self {
            Self::NObject => "nobject",
            Self::NContext => "ncontext",
            Self::Reserved(_) => "reserved",
        }
    }
}
broadcast_core::impl_spec_display!(BindingType, Reserved);

// ── Message header constants ──────────────────────────────────────────────────

/// `magic` offset in the BIOP message header.
const BIOP_MAGIC_OFFSET: usize = 0;
/// `biop_version.major` offset in the BIOP message header.
const BIOP_VERSION_MAJOR_OFFSET: usize = 4;
/// `biop_version.minor` offset in the BIOP message header.
const BIOP_VERSION_MINOR_OFFSET: usize = 5;
/// `byte_order` offset in the BIOP message header.
const BIOP_BYTE_ORDER_OFFSET: usize = 6;
/// `message_type` offset in the BIOP message header.
const BIOP_MESSAGE_TYPE_OFFSET: usize = 7;
/// `message_size` offset in the BIOP message header.
const BIOP_MESSAGE_SIZE_OFFSET: usize = 8;
/// BIOP message header: magic(4)+major(1)+minor(1)+byte_order(1)+message_type(1)+message_size(4) = 12.
const BIOP_HEADER_LEN: usize = BIOP_MESSAGE_SIZE_OFFSET + core::mem::size_of::<u32>();
/// `objectKey_length` (1 byte) field size.
const OBJECT_KEY_LEN_FIELD: usize = 1;
/// `objectKind_length` (4 bytes) field size.
const OBJECT_KIND_LEN_FIELD: usize = 4;
/// `objectKind_data` is always 4 bytes in DVB.
pub const OBJECT_KIND_DATA_LEN: usize = 4;
/// `objectInfo_length` (2 bytes) field size.
const OBJECT_INFO_LEN_FIELD: usize = 2;
/// `serviceContextList_count` (1 byte) field size.
const SERVICE_CONTEXT_COUNT_FIELD: usize = 1;
/// `context_id` offset in a service context entry.
const SERVICE_CONTEXT_ID_OFFSET: usize = 0;
/// `context_id` width.
const SERVICE_CONTEXT_ID_LEN: usize = core::mem::size_of::<u32>();
/// `context_data_length` offset in a service context entry.
const SERVICE_CONTEXT_DATA_LEN_OFFSET: usize = SERVICE_CONTEXT_ID_OFFSET + SERVICE_CONTEXT_ID_LEN;
/// `context_data_length` width.
const SERVICE_CONTEXT_DATA_LEN_LEN: usize = core::mem::size_of::<u16>();
/// Per service context: context_id(4) + context_data_length(2).
const SERVICE_CONTEXT_FIXED: usize = SERVICE_CONTEXT_DATA_LEN_OFFSET + SERVICE_CONTEXT_DATA_LEN_LEN;
/// `messageBody_length` (4 bytes) field size.
const MESSAGE_BODY_LEN_FIELD: usize = 4;
/// `bindings_count` (2 bytes) field size.
const BINDINGS_COUNT_FIELD: usize = 2;
/// `nameComponents_count` in a BIOP binding name: 1 byte.
const BINDING_NAME_COUNT_FIELD: usize = 1;
/// `bindingType` (1 byte) field.
const BINDING_TYPE_FIELD: usize = 1;
/// `objectInfo_length` in a binding (2 bytes).
const BINDING_OBJ_INFO_LEN_FIELD: usize = 2;
/// FileMessage: `content_length` (4 bytes).
const FILE_CONTENT_LEN_FIELD: usize = 4;
/// FileMessage: `ContentSize` (8 bytes, first 8 bytes of objectInfo).
const FILE_CONTENT_SIZE_LEN: usize = 8;
/// StreamMessage: `aDescription_length` field (1 byte).
const STREAM_ADESC_LEN_FIELD: usize = 1;
/// `duration.aSeconds` offset in the Info_T block.
const STREAM_SECONDS_OFFSET: usize = 0;
/// `duration.aSeconds` width.
const STREAM_SECONDS_LEN: usize = core::mem::size_of::<i32>();
/// `duration.aMicroSeconds` offset in the Info_T block.
const STREAM_MICROS_OFFSET: usize = STREAM_SECONDS_OFFSET + STREAM_SECONDS_LEN;
/// `duration.aMicroSeconds` width.
const STREAM_MICROS_LEN: usize = core::mem::size_of::<u16>();
/// `audio` offset in the Info_T block.
const STREAM_AUDIO_OFFSET: usize = STREAM_MICROS_OFFSET + STREAM_MICROS_LEN;
/// `video` offset in the Info_T block.
const STREAM_VIDEO_OFFSET: usize = STREAM_AUDIO_OFFSET + 1;
/// `data` offset in the Info_T block.
const STREAM_DATA_OFFSET: usize = STREAM_VIDEO_OFFSET + 1;
/// StreamMessage: `duration.aSeconds`(4) + `duration.aMicroSeconds`(2) + `audio`(1) + `video`(1) + `data`(1) = 9.
const STREAM_INFO_FIXED: usize = STREAM_DATA_OFFSET + 1;
/// StreamMessage/StreamEventMessage: `taps_count` field (1 byte) in the message body.
const STREAM_TAPS_COUNT_FIELD: usize = 1;
/// StreamEventMessage: `eventNames_count` field (2 bytes).
const STREAM_EVENT_NAMES_COUNT_FIELD: usize = 2;
/// StreamEventMessage: per `eventName_length` field (1 byte).
const STREAM_EVENT_NAME_LEN_FIELD: usize = 1;
/// StreamEventMessage: `eventIds_count` field (1 byte).
const STREAM_EVENT_IDS_COUNT_FIELD: usize = 1;
/// StreamEventMessage: each `eventId` (2 bytes).
const STREAM_EVENT_ID_LEN: usize = 2;
/// `ModuleTimeOut` offset in ModuleInfo.
const MODULE_TIMEOUT_OFFSET: usize = 0;
/// `ModuleTimeOut` width.
const MODULE_TIMEOUT_LEN: usize = core::mem::size_of::<u32>();
/// `BlockTimeOut` offset in ModuleInfo.
const MODULE_BLOCK_TIMEOUT_OFFSET: usize = MODULE_TIMEOUT_OFFSET + MODULE_TIMEOUT_LEN;
/// `MinBlockTime` offset in ModuleInfo.
const MODULE_MIN_BLOCK_TIME_OFFSET: usize = MODULE_BLOCK_TIMEOUT_OFFSET + MODULE_TIMEOUT_LEN;
/// `taps_count` offset in ModuleInfo.
const MODULE_TAPS_COUNT_OFFSET: usize = MODULE_MIN_BLOCK_TIME_OFFSET + MODULE_TIMEOUT_LEN;
/// ModuleInfo: ModuleTimeOut(4)+BlockTimeOut(4)+MinBlockTime(4) = 12.
const MODULE_INFO_FIXED: usize = MODULE_TAPS_COUNT_OFFSET;
/// ModuleInfo: taps_count (1 byte).
const MODULE_TAPS_COUNT_FIELD: usize = 1;
/// ModuleInfo: UserInfoLength (1 byte) — note: 8-bit, not 16-bit.
const MODULE_USER_INFO_LEN_FIELD: usize = 1;
/// SGI: downloadTaps_count (1 byte).
const SGI_DOWNLOAD_TAPS_COUNT_FIELD: usize = 1;
/// SGI: userInfoLength (2 bytes).
const SGI_USER_INFO_LEN_FIELD: usize = 2;
/// Cap on preallocation from a binding name count.
const MAX_NAME_PREALLOC: usize = 4;
/// Cap on preallocation from a service-context or tap count.
const MAX_ENTRIES_PREALLOC: usize = 16;
/// Cap on preallocation from a bindings count.
const MAX_BINDINGS_PREALLOC: usize = 256;
/// Cap on preallocation from an event-name or event-id count.
const MAX_EVENT_PREALLOC: usize = 64;
/// Cap on preallocation from a ModuleInfo tap count.
const MAX_MODULE_TAPS_PREALLOC: usize = 8;

// ── Binding ───────────────────────────────────────────────────────────────────

/// One binding in a `DirectoryMessage` or `ServiceGatewayMessage`.
/// TR 101 202 §4.7.4.1, Table 4.9.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Binding<'a> {
    /// Name components — DVB: exactly one component.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub name: Vec<NameComponent<'a>>,
    /// `bindingType` — `0x01` (`nobject`) or `0x02` (`ncontext`); see the module-level constants.
    pub binding_type: BindingType,
    /// IOR of the bound object.
    pub ior: Ior<'a>,
    /// Per-binding `objectInfo` data.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub object_info: &'a [u8],
}

impl<'a> Binding<'a> {
    fn parse_from(bytes: &'a [u8], pos: usize, end: usize) -> Result<(Self, usize)> {
        // nameComponents_count (1 byte)
        if pos + BINDING_NAME_COUNT_FIELD > end {
            return Err(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort::new(
                    pos + BINDING_NAME_COUNT_FIELD,
                    end,
                    "Binding nameComponents_count",
                ),
            ));
        }
        let name_count = bytes[pos] as usize;
        let mut cur = pos + BINDING_NAME_COUNT_FIELD;
        let mut name = Vec::with_capacity(name_count.min(MAX_NAME_PREALLOC));
        for _ in 0..name_count {
            let (nc, next) = NameComponent::parse_8bit(bytes, cur, end)?;
            name.push(nc);
            cur = next;
        }

        // bindingType (1 byte)
        if cur + BINDING_TYPE_FIELD > end {
            return Err(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort::new(
                    cur + BINDING_TYPE_FIELD,
                    end,
                    "Binding bindingType",
                ),
            ));
        }
        let binding_type = BindingType::from_u8(bytes[cur]);
        cur += BINDING_TYPE_FIELD;

        // IOR — `parse_at` reads from the front of `ior_slice` and reports
        // exactly how many bytes it consumed; using `ior.serialized_len()`
        // as a stand-in for that (as this used to) is only correct if the
        // parsed IOR's wire form has no internal slack anywhere, which
        // `Ior::parse_prefix` now enforces at every level (r02-W7).
        let ior_slice = &bytes[cur..end];
        let (ior, ior_len) = Ior::parse_prefix(ior_slice)?;
        cur += ior_len;

        // objectInfo_length (2 bytes)
        let (boi, _) = bytes[cur..end]
            .split_first_chunk::<{ BINDING_OBJ_INFO_LEN_FIELD }>()
            .ok_or(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort::new(
                    cur + BINDING_OBJ_INFO_LEN_FIELD,
                    end,
                    "Binding objectInfo_length",
                ),
            ))?;
        let obj_info_len = u16::from_be_bytes(*boi) as usize;
        cur += BINDING_OBJ_INFO_LEN_FIELD;
        if cur + obj_info_len > end {
            return Err(Error::SectionLengthOverflow {
                declared: obj_info_len,
                available: end - cur,
            });
        }
        let object_info = &bytes[cur..cur + obj_info_len];
        cur += obj_info_len;

        Ok((
            Binding {
                name,
                binding_type,
                ior,
                object_info,
            },
            cur,
        ))
    }

    fn serialized_len(&self) -> usize {
        let name_len: usize = self.name.iter().map(|n| n.serialized_len_8bit()).sum();
        BINDING_NAME_COUNT_FIELD
            + name_len
            + BINDING_TYPE_FIELD
            + self.ior.serialized_len()
            + BINDING_OBJ_INFO_LEN_FIELD
            + self.object_info.len()
    }

    fn serialize_into_buf(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "Binding")?;
        if self.name.len() > u8::MAX as usize {
            return Err(Error::SectionLengthOverflow {
                declared: self.name.len(),
                available: u8::MAX as usize,
            });
        }
        buf[0] = broadcast_core::len::fit_u8(self.name.len(), "self.name")?;
        let mut pos = BINDING_NAME_COUNT_FIELD;
        for nc in &self.name {
            let written = nc.serialize_8bit(&mut buf[pos..])?;
            pos += written;
        }
        buf[pos] = self.binding_type.to_u8();
        pos += BINDING_TYPE_FIELD;
        let written = self.ior.serialize_into(&mut buf[pos..])?;
        pos += written;
        buf[pos..pos + BINDING_OBJ_INFO_LEN_FIELD].copy_from_slice(
            &broadcast_core::len::fit_u16(self.object_info.len(), "self.object_info")?
                .to_be_bytes(),
        );
        pos += BINDING_OBJ_INFO_LEN_FIELD;
        buf[pos..pos + self.object_info.len()].copy_from_slice(self.object_info);
        pos += self.object_info.len();
        Ok(pos)
    }
}

// ── ServiceContext ────────────────────────────────────────────────────────────

/// One `serviceContext` entry in a BIOP message's `serviceContextList`.
/// ISO/IEC 13818-6 / TR 101 202 §4.7.4.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ServiceContext<'a> {
    /// CDR `context_id` (32-bit).
    pub context_id: u32,
    /// `context_data` bytes.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub data: &'a [u8],
}

/// The number of bytes the BIOP message at the start of `bytes` occupies,
/// from its magic and `message_size` alone, so a walker can step over a
/// message whose body it could not parse.
///
/// # Errors
///
/// `bytes` does not start with a BIOP header, or declares more than it holds.
pub fn biop_frame_len(bytes: &[u8]) -> Result<usize> {
    let magic = crate::wire::be_u32(bytes, BIOP_MAGIC_OFFSET, "BIOP magic")?;
    if magic != BIOP_MAGIC {
        return Err(Error::InvalidSync(broadcast_core::error::InvalidSync::new(
            "BIOP magic",
            BIOP_MAGIC,
            magic,
        )));
    }
    let size = crate::wire::be_u32(bytes, BIOP_MESSAGE_SIZE_OFFSET, "message_size")?;
    Ok(super::span(BIOP_HEADER_LEN, size, bytes.len())?.end)
}

// ── Helpers ───────────────────────────────────────────────────────────────────

/// Parse the common BIOP message header (magic, version, byte_order, message_type,
/// message_size, objectKey, objectKind).
/// Returns (object_key, object_kind_bytes, message_size, end_of_header_pos).
fn parse_biop_header(bytes: &[u8]) -> Result<(&[u8], [u8; OBJECT_KIND_DATA_LEN], usize, usize)> {
    let total = bytes.len();
    let (bhdr, _) = bytes
        .split_first_chunk::<BIOP_HEADER_LEN>()
        .ok_or(Error::BufferTooShort(
            broadcast_core::error::BufferTooShort::new(
                BIOP_HEADER_LEN,
                total,
                "BIOP message header",
            ),
        ))?;
    let magic = crate::wire::be_u32(bhdr, BIOP_MAGIC_OFFSET, "BIOP magic")?;
    if magic != BIOP_MAGIC {
        return Err(Error::InvalidSync(broadcast_core::error::InvalidSync::new(
            "BIOP magic",
            BIOP_MAGIC,
            magic,
        )));
    }
    if bhdr[BIOP_VERSION_MAJOR_OFFSET] != BIOP_VERSION_MAJOR
        || bhdr[BIOP_VERSION_MINOR_OFFSET] != BIOP_VERSION_MINOR
    {
        return Err(Error::InvalidValue(
            broadcast_core::error::InvalidValue::new(
                "biop_version",
                u64::from(crate::wire::be_u16(
                    bhdr,
                    BIOP_VERSION_MAJOR_OFFSET,
                    "biop_version",
                )?),
                "must be 1.0 (0x0100)",
            ),
        ));
    }
    if bhdr[BIOP_BYTE_ORDER_OFFSET] != BYTE_ORDER_BIG_ENDIAN {
        return Err(Error::InvalidValue(
            broadcast_core::error::InvalidValue::new(
                "byte_order",
                u64::from(bhdr[BIOP_BYTE_ORDER_OFFSET]),
                "must be 0x00 (big-endian)",
            ),
        ));
    }
    // bhdr[7] = message_type (must be 0x00 per DVB)
    let message_size_wire = crate::wire::be_u32(bhdr, BIOP_MESSAGE_SIZE_OFFSET, "message_size")?;
    let end = super::span(BIOP_HEADER_LEN, message_size_wire, total)?.end;
    let message_size = message_size_wire as usize;
    let mut pos = BIOP_HEADER_LEN;

    // objectKey_length (1 byte) + objectKey_data
    if pos + OBJECT_KEY_LEN_FIELD > end {
        return Err(Error::BufferTooShort(
            broadcast_core::error::BufferTooShort::new(
                pos + OBJECT_KEY_LEN_FIELD,
                end,
                "BIOP objectKey_length",
            ),
        ));
    }
    let obj_key_len = bytes[pos] as usize;
    pos += OBJECT_KEY_LEN_FIELD;
    if pos + obj_key_len > end {
        return Err(Error::SectionLengthOverflow {
            declared: obj_key_len,
            available: end - pos,
        });
    }
    let object_key = &bytes[pos..pos + obj_key_len];
    pos += obj_key_len;

    // objectKind_length (4 bytes) + objectKind_data (4 bytes)
    let (bkl, _) = bytes[pos..end]
        .split_first_chunk::<{ OBJECT_KIND_LEN_FIELD }>()
        .ok_or(Error::BufferTooShort(
            broadcast_core::error::BufferTooShort::new(
                pos + OBJECT_KIND_LEN_FIELD,
                end,
                "BIOP objectKind_length",
            ),
        ))?;
    let kind_len = u32::from_be_bytes(*bkl) as usize;
    pos += OBJECT_KIND_LEN_FIELD;
    if kind_len != OBJECT_KIND_DATA_LEN {
        return Err(Error::ValueOutOfRange {
            field: "objectKind_length",
            reason: "DVB BIOP objectKind must be exactly 4 bytes",
        });
    }
    if pos + OBJECT_KIND_DATA_LEN > end {
        return Err(Error::SectionLengthOverflow {
            declared: OBJECT_KIND_DATA_LEN,
            available: end - pos,
        });
    }
    let mut kind_bytes = [0u8; OBJECT_KIND_DATA_LEN];
    kind_bytes.copy_from_slice(&bytes[pos..pos + OBJECT_KIND_DATA_LEN]);
    pos += OBJECT_KIND_DATA_LEN;

    Ok((object_key, kind_bytes, message_size, pos))
}

/// Parse the `serviceContextList` and return the typed entries plus the
/// position after the list.
fn parse_service_context_list(
    bytes: &[u8],
    pos: usize,
    end: usize,
) -> Result<(Vec<ServiceContext<'_>>, usize)> {
    if pos + SERVICE_CONTEXT_COUNT_FIELD > end {
        return Err(Error::BufferTooShort(
            broadcast_core::error::BufferTooShort::new(
                pos + SERVICE_CONTEXT_COUNT_FIELD,
                end,
                "serviceContextList_count",
            ),
        ));
    }
    let count = bytes[pos] as usize;
    let mut cur = pos + SERVICE_CONTEXT_COUNT_FIELD;
    let mut list = Vec::with_capacity(count.min(MAX_ENTRIES_PREALLOC));
    for _ in 0..count {
        let (sch, _) = bytes[cur..end]
            .split_first_chunk::<SERVICE_CONTEXT_FIXED>()
            .ok_or(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort::new(
                    cur + SERVICE_CONTEXT_FIXED,
                    end,
                    "serviceContext entry",
                ),
            ))?;
        let context_id = crate::wire::be_u32(sch, SERVICE_CONTEXT_ID_OFFSET, "context_id")?;
        let ctx_data_len =
            crate::wire::be_u16(sch, SERVICE_CONTEXT_DATA_LEN_OFFSET, "context_data_length")?
                as usize;
        cur += SERVICE_CONTEXT_FIXED;
        if cur + ctx_data_len > end {
            return Err(Error::SectionLengthOverflow {
                declared: ctx_data_len,
                available: end - cur,
            });
        }
        let data = &bytes[cur..cur + ctx_data_len];
        cur += ctx_data_len;
        list.push(ServiceContext { context_id, data });
    }
    Ok((list, cur))
}

/// Serialized byte length of a `serviceContextList` (count byte + all entries).
fn service_context_list_len(list: &[ServiceContext]) -> usize {
    SERVICE_CONTEXT_COUNT_FIELD
        + list
            .iter()
            .map(|e| SERVICE_CONTEXT_FIXED + e.data.len())
            .sum::<usize>()
}

/// Write a `serviceContextList` into `buf` starting at offset 0. Returns bytes written.
fn write_service_context_list(buf: &mut [u8], list: &[ServiceContext]) -> Result<usize> {
    if list.len() > u8::MAX as usize {
        return Err(Error::SectionLengthOverflow {
            declared: list.len(),
            available: u8::MAX as usize,
        });
    }
    buf[0] = broadcast_core::len::fit_u8(list.len(), "list")?;
    let mut pos = SERVICE_CONTEXT_COUNT_FIELD;
    for entry in list {
        if entry.data.len() > u16::MAX as usize {
            return Err(Error::SectionLengthOverflow {
                declared: entry.data.len(),
                available: u16::MAX as usize,
            });
        }
        buf[pos..pos + SERVICE_CONTEXT_ID_LEN].copy_from_slice(&entry.context_id.to_be_bytes());
        buf[pos + SERVICE_CONTEXT_DATA_LEN_OFFSET
            ..pos + SERVICE_CONTEXT_DATA_LEN_OFFSET + SERVICE_CONTEXT_DATA_LEN_LEN]
            .copy_from_slice(
                &broadcast_core::len::fit_u16(entry.data.len(), "entry.data")?.to_be_bytes(),
            );
        pos += SERVICE_CONTEXT_FIXED;
        buf[pos..pos + entry.data.len()].copy_from_slice(entry.data);
        pos += entry.data.len();
    }
    Ok(pos)
}

/// Write the 12-byte BIOP message header to `buf` at position 0.
fn write_biop_header(buf: &mut [u8], message_size: u32) {
    buf[BIOP_MAGIC_OFFSET..BIOP_VERSION_MAJOR_OFFSET].copy_from_slice(&BIOP_MAGIC.to_be_bytes());
    buf[BIOP_VERSION_MAJOR_OFFSET] = BIOP_VERSION_MAJOR;
    buf[BIOP_VERSION_MINOR_OFFSET] = BIOP_VERSION_MINOR;
    buf[BIOP_BYTE_ORDER_OFFSET] = BYTE_ORDER_BIG_ENDIAN;
    buf[BIOP_MESSAGE_TYPE_OFFSET] = 0; // message_type
    buf[BIOP_MESSAGE_SIZE_OFFSET..BIOP_HEADER_LEN].copy_from_slice(&message_size.to_be_bytes());
}

// ── DirectoryMessage ──────────────────────────────────────────────────────────

/// BIOP::DirectoryMessage — or ServiceGatewayMessage (same wire format, kind differs).
/// TR 101 202 §4.7.4.1/§4.7.4.4, Table 4.9.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct DirectoryMessage<'a> {
    /// Object kind (`"dir\0"` or `"srg\0"`).
    pub object_kind: [u8; OBJECT_KIND_DATA_LEN],
    /// `objectKey_data`.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub object_key: &'a [u8],
    /// `objectInfo_data` (after key and kind but before serviceContextList).
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub object_info: &'a [u8],
    /// Parsed `serviceContextList` entries.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub service_context: Vec<ServiceContext<'a>>,
    /// Binding entries.
    pub bindings: Vec<Binding<'a>>,
}

impl<'a> DirectoryMessage<'a> {
    /// True if this is a ServiceGateway object (`object_kind == "srg\0"`).
    pub fn is_service_gateway(&self) -> bool {
        &self.object_kind == b"srg\0"
    }

    fn parse_from(
        bytes: &'a [u8],
        object_key: &'a [u8],
        object_kind: [u8; OBJECT_KIND_DATA_LEN],
        pos: usize,
        end: usize,
    ) -> Result<Self> {
        let mut cur = pos;

        // objectInfo_length (2 bytes) + objectInfo_data
        let (bdoi, _) = bytes[cur..end]
            .split_first_chunk::<{ OBJECT_INFO_LEN_FIELD }>()
            .ok_or(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort::new(
                    cur + OBJECT_INFO_LEN_FIELD,
                    end,
                    "DirectoryMessage objectInfo_length",
                ),
            ))?;
        let obj_info_len = u16::from_be_bytes(*bdoi) as usize;
        cur += OBJECT_INFO_LEN_FIELD;
        if cur + obj_info_len > end {
            return Err(Error::SectionLengthOverflow {
                declared: obj_info_len,
                available: end - cur,
            });
        }
        let object_info = &bytes[cur..cur + obj_info_len];
        cur += obj_info_len;

        // serviceContextList (raw)
        let (service_context, next) = parse_service_context_list(bytes, cur, end)?;
        cur = next;

        // messageBody_length (4 bytes)
        let (bbl, _) = bytes[cur..end]
            .split_first_chunk::<{ MESSAGE_BODY_LEN_FIELD }>()
            .ok_or(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort::new(
                    cur + MESSAGE_BODY_LEN_FIELD,
                    end,
                    "DirectoryMessage messageBody_length",
                ),
            ))?;
        let body_len_wire = u32::from_be_bytes(*bbl);
        cur += MESSAGE_BODY_LEN_FIELD;
        let body_end = super::span(cur, body_len_wire, end)?.end;

        // bindings_count (2 bytes)
        let (bbc, _) = bytes[cur..body_end]
            .split_first_chunk::<{ BINDINGS_COUNT_FIELD }>()
            .ok_or(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort::new(
                    cur + BINDINGS_COUNT_FIELD,
                    body_end,
                    "DirectoryMessage bindings_count",
                ),
            ))?;
        let bindings_count = u16::from_be_bytes(*bbc) as usize;
        cur += BINDINGS_COUNT_FIELD;

        let mut bindings = Vec::with_capacity(bindings_count.min(MAX_BINDINGS_PREALLOC));
        for _ in 0..bindings_count {
            let (binding, next) = Binding::parse_from(bytes, cur, body_end)?;
            bindings.push(binding);
            cur = next;
        }

        Ok(DirectoryMessage {
            object_kind,
            object_key,
            object_info,
            service_context,
            bindings,
        })
    }

    fn body_len(&self) -> usize {
        let bindings_len: usize = self.bindings.iter().map(|b| b.serialized_len()).sum();
        BINDINGS_COUNT_FIELD + bindings_len
    }

    fn serialized_len_inner(&self) -> usize {
        // after the header: objectKey + objectKind + objectInfo + serviceContext + messageBody
        let key_part = OBJECT_KEY_LEN_FIELD
            + self.object_key.len()
            + OBJECT_KIND_LEN_FIELD
            + OBJECT_KIND_DATA_LEN;
        let info_part = OBJECT_INFO_LEN_FIELD + self.object_info.len();
        let svc_ctx_part = service_context_list_len(&self.service_context);
        let body_part = MESSAGE_BODY_LEN_FIELD + self.body_len();
        key_part + info_part + svc_ctx_part + body_part
    }

    /// Total serialized length including the 12-byte BIOP header.
    pub fn serialized_len_total(&self) -> usize {
        BIOP_HEADER_LEN + self.serialized_len_inner()
    }

    fn serialize_into_buf(&self, buf: &mut [u8]) -> Result<usize> {
        let inner_len = self.serialized_len_inner();
        let total = BIOP_HEADER_LEN + inner_len;
        need_out(buf, total, "DirectoryMessage")?;
        write_biop_header(buf, broadcast_core::len::fit_u32(inner_len, "messageSize")?);
        let mut pos = BIOP_HEADER_LEN;

        // objectKey
        buf[pos] = broadcast_core::len::fit_u8(self.object_key.len(), "self.object_key")?;
        pos += OBJECT_KEY_LEN_FIELD;
        buf[pos..pos + self.object_key.len()].copy_from_slice(self.object_key);
        pos += self.object_key.len();

        // objectKind
        buf[pos..pos + OBJECT_KIND_LEN_FIELD]
            .copy_from_slice(&(OBJECT_KIND_DATA_LEN as u32).to_be_bytes());
        pos += OBJECT_KIND_LEN_FIELD;
        buf[pos..pos + OBJECT_KIND_DATA_LEN].copy_from_slice(&self.object_kind);
        pos += OBJECT_KIND_DATA_LEN;

        // objectInfo
        if self.object_info.len() > u16::MAX as usize {
            return Err(Error::SectionLengthOverflow {
                declared: self.object_info.len(),
                available: u16::MAX as usize,
            });
        }
        buf[pos..pos + OBJECT_INFO_LEN_FIELD].copy_from_slice(
            &broadcast_core::len::fit_u16(self.object_info.len(), "self.object_info")?
                .to_be_bytes(),
        );
        pos += OBJECT_INFO_LEN_FIELD;
        buf[pos..pos + self.object_info.len()].copy_from_slice(self.object_info);
        pos += self.object_info.len();

        // serviceContextList
        pos += write_service_context_list(&mut buf[pos..], &self.service_context)?;

        // messageBody
        let body_len = self.body_len();
        let body_len = broadcast_core::len::fit_u32(body_len, "messageBody_length")?;
        buf[pos..pos + MESSAGE_BODY_LEN_FIELD].copy_from_slice(&body_len.to_be_bytes());
        pos += MESSAGE_BODY_LEN_FIELD;

        // bindings_count
        buf[pos..pos + BINDINGS_COUNT_FIELD].copy_from_slice(
            &broadcast_core::len::fit_u16(self.bindings.len(), "self.bindings")?.to_be_bytes(),
        );
        pos += BINDINGS_COUNT_FIELD;

        for binding in &self.bindings {
            let written = binding.serialize_into_buf(&mut buf[pos..])?;
            pos += written;
        }

        Ok(total)
    }
}

// ── FileMessage ───────────────────────────────────────────────────────────────

/// BIOP::FileMessage — TR 101 202 §4.7.4.2, Table 4.10.
///
/// `objectInfo_length ≥ 8`; the first 8 bytes of objectInfo are the
/// `DSM::File::ContentSize` (64-bit big-endian).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct FileMessage<'a> {
    /// `objectKey_data`.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub object_key: &'a [u8],
    /// `DSM::File::ContentSize` from the first 8 bytes of objectInfo.
    pub content_size: u64,
    /// Remaining objectInfo bytes after the 8-byte ContentSize.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub object_info_extra: &'a [u8],
    /// Parsed `serviceContextList` entries.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub service_context: Vec<ServiceContext<'a>>,
    /// File content bytes.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub content: &'a [u8],
}

impl<'a> FileMessage<'a> {
    fn parse_from(bytes: &'a [u8], object_key: &'a [u8], pos: usize, end: usize) -> Result<Self> {
        let mut cur = pos;

        // objectInfo_length (2 bytes)
        let (bfoi, _) = bytes[cur..end]
            .split_first_chunk::<{ OBJECT_INFO_LEN_FIELD }>()
            .ok_or(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort::new(
                    cur + OBJECT_INFO_LEN_FIELD,
                    end,
                    "FileMessage objectInfo_length",
                ),
            ))?;
        let obj_info_len = u16::from_be_bytes(*bfoi) as usize;
        cur += OBJECT_INFO_LEN_FIELD;
        if obj_info_len < FILE_CONTENT_SIZE_LEN {
            return Err(Error::ValueOutOfRange {
                field: "FileMessage.objectInfo_length",
                reason: "FileMessage objectInfo must be at least 8 bytes (ContentSize)",
            });
        }
        if cur + obj_info_len > end {
            return Err(Error::SectionLengthOverflow {
                declared: obj_info_len,
                available: end - cur,
            });
        }
        let (bcs, _) = bytes[cur..end]
            .split_first_chunk::<{ FILE_CONTENT_SIZE_LEN }>()
            .ok_or(Error::SectionLengthOverflow {
                declared: obj_info_len,
                available: end - cur,
            })?;
        let content_size = u64::from_be_bytes(*bcs);
        let object_info_extra = &bytes[cur + FILE_CONTENT_SIZE_LEN..cur + obj_info_len];
        cur += obj_info_len;

        // serviceContextList
        let (service_context, next) = parse_service_context_list(bytes, cur, end)?;
        cur = next;

        // messageBody_length (4 bytes)
        let (bfbl, _) = bytes[cur..end]
            .split_first_chunk::<{ MESSAGE_BODY_LEN_FIELD }>()
            .ok_or(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort::new(
                    cur + MESSAGE_BODY_LEN_FIELD,
                    end,
                    "FileMessage messageBody_length",
                ),
            ))?;
        let body_len_wire = u32::from_be_bytes(*bfbl);
        cur += MESSAGE_BODY_LEN_FIELD;
        let body_end = super::span(cur, body_len_wire, end)?.end;

        // content_length (4 bytes) + content_data
        let (bfcl, _) = bytes[cur..body_end]
            .split_first_chunk::<{ FILE_CONTENT_LEN_FIELD }>()
            .ok_or(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort::new(
                    cur + FILE_CONTENT_LEN_FIELD,
                    body_end,
                    "FileMessage content_length",
                ),
            ))?;
        let content_len_wire = u32::from_be_bytes(*bfcl);
        cur += FILE_CONTENT_LEN_FIELD;
        let content_range = super::span(cur, content_len_wire, body_end)?;
        let content = &bytes[content_range];

        Ok(FileMessage {
            object_key,
            content_size,
            object_info_extra,
            service_context,
            content,
        })
    }

    fn serialized_len_inner(&self) -> usize {
        let obj_info_total = FILE_CONTENT_SIZE_LEN + self.object_info_extra.len();
        OBJECT_KEY_LEN_FIELD
            + self.object_key.len()
            + OBJECT_KIND_LEN_FIELD
            + OBJECT_KIND_DATA_LEN
            + OBJECT_INFO_LEN_FIELD
            + obj_info_total
            + service_context_list_len(&self.service_context)
            + MESSAGE_BODY_LEN_FIELD
            + FILE_CONTENT_LEN_FIELD
            + self.content.len()
    }

    /// Total serialized length including the 12-byte BIOP header.
    pub fn serialized_len_total(&self) -> usize {
        BIOP_HEADER_LEN + self.serialized_len_inner()
    }

    fn serialize_into_buf(&self, buf: &mut [u8]) -> Result<usize> {
        let inner_len = self.serialized_len_inner();
        let total = BIOP_HEADER_LEN + inner_len;
        need_out(buf, total, "FileMessage")?;
        write_biop_header(buf, broadcast_core::len::fit_u32(inner_len, "messageSize")?);
        let mut pos = BIOP_HEADER_LEN;

        buf[pos] = broadcast_core::len::fit_u8(self.object_key.len(), "objectKey_length")?;
        pos += OBJECT_KEY_LEN_FIELD;
        buf[pos..pos + self.object_key.len()].copy_from_slice(self.object_key);
        pos += self.object_key.len();

        // objectKind = "fil\0"
        buf[pos..pos + OBJECT_KIND_LEN_FIELD]
            .copy_from_slice(&(OBJECT_KIND_DATA_LEN as u32).to_be_bytes());
        pos += OBJECT_KIND_LEN_FIELD;
        buf[pos..pos + OBJECT_KIND_DATA_LEN].copy_from_slice(b"fil\0");
        pos += OBJECT_KIND_DATA_LEN;

        // objectInfo: ContentSize(8) + extra
        let obj_info_total = FILE_CONTENT_SIZE_LEN + self.object_info_extra.len();
        let obj_info_total = broadcast_core::len::fit_u16(obj_info_total, "objectInfo_length")?;
        buf[pos..pos + OBJECT_INFO_LEN_FIELD].copy_from_slice(&obj_info_total.to_be_bytes());
        pos += OBJECT_INFO_LEN_FIELD;
        buf[pos..pos + FILE_CONTENT_SIZE_LEN].copy_from_slice(&self.content_size.to_be_bytes());
        pos += FILE_CONTENT_SIZE_LEN;
        buf[pos..pos + self.object_info_extra.len()].copy_from_slice(self.object_info_extra);
        pos += self.object_info_extra.len();

        // serviceContextList
        pos += write_service_context_list(&mut buf[pos..], &self.service_context)?;

        // messageBody
        let body_len = FILE_CONTENT_LEN_FIELD + self.content.len();
        let body_len = broadcast_core::len::fit_u32(body_len, "messageBody_length")?;
        buf[pos..pos + MESSAGE_BODY_LEN_FIELD].copy_from_slice(&body_len.to_be_bytes());
        pos += MESSAGE_BODY_LEN_FIELD;
        let content_len = broadcast_core::len::fit_u32(self.content.len(), "File_content_length")?;
        buf[pos..pos + FILE_CONTENT_LEN_FIELD].copy_from_slice(&content_len.to_be_bytes());
        pos += FILE_CONTENT_LEN_FIELD;
        buf[pos..pos + self.content.len()].copy_from_slice(self.content);

        Ok(total)
    }
}

// ── DsmStreamInfo ─────────────────────────────────────────────────────────────

/// `DSM::Stream::Info_T` — the mandatory objectInfo head shared by
/// `StreamMessage` and `StreamEventMessage`.
/// TR 101 202 §4.7.4.3, Table 4.11.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct DsmStreamInfo<'a> {
    /// `aDescription_bytes` — freeform description of the stream.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub description: &'a [u8],
    /// `duration.aSeconds` — AppNPT seconds (signed, `simsbf`).
    pub duration_seconds: i32,
    /// `duration.aMicroSeconds`.
    pub duration_microseconds: u16,
    /// `audio` flag byte.
    pub audio: u8,
    /// `video` flag byte.
    pub video: u8,
    /// `data` flag byte.
    pub data: u8,
}

impl<'a> DsmStreamInfo<'a> {
    /// Serialized byte length of this Info_T block (N2 + 10 per the spec).
    fn serialized_len(&self) -> usize {
        STREAM_ADESC_LEN_FIELD + self.description.len() + STREAM_INFO_FIXED
    }

    /// Parse an Info_T block from `bytes[pos..end]`, return `(Self, next_pos)`.
    fn parse_from(bytes: &'a [u8], pos: usize, end: usize) -> Result<(Self, usize)> {
        // aDescription_length (1 byte)
        if pos + STREAM_ADESC_LEN_FIELD > end {
            return Err(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort::new(
                    pos + STREAM_ADESC_LEN_FIELD,
                    end,
                    "DsmStreamInfo aDescription_length",
                ),
            ));
        }
        let desc_len = bytes[pos] as usize;
        let mut cur = pos + STREAM_ADESC_LEN_FIELD;

        // aDescription_bytes
        if cur + desc_len > end {
            return Err(Error::SectionLengthOverflow {
                declared: desc_len,
                available: end - cur,
            });
        }
        let description = &bytes[cur..cur + desc_len];
        cur += desc_len;

        // duration.aSeconds(4 signed) + aMicroSeconds(2) + audio(1) + video(1) + data(1)
        let (sif, _) = bytes[cur..end]
            .split_first_chunk::<STREAM_INFO_FIXED>()
            .ok_or(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort::new(
                    cur + STREAM_INFO_FIXED,
                    end,
                    "DsmStreamInfo fixed fields",
                ),
            ))?;
        let mut seconds = [0u8; STREAM_SECONDS_LEN];
        seconds.copy_from_slice(
            &sif[STREAM_SECONDS_OFFSET..STREAM_SECONDS_OFFSET + STREAM_SECONDS_LEN],
        );
        let duration_seconds = i32::from_be_bytes(seconds);
        let duration_microseconds =
            crate::wire::be_u16(sif, STREAM_MICROS_OFFSET, "aMicroSeconds")?;
        let audio = sif[STREAM_AUDIO_OFFSET];
        let video = sif[STREAM_VIDEO_OFFSET];
        let data = sif[STREAM_DATA_OFFSET];
        cur += STREAM_INFO_FIXED;

        Ok((
            DsmStreamInfo {
                description,
                duration_seconds,
                duration_microseconds,
                audio,
                video,
                data,
            },
            cur,
        ))
    }

    fn serialize_into_buf(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "DsmStreamInfo")?;
        if self.description.len() > u8::MAX as usize {
            return Err(Error::SectionLengthOverflow {
                declared: self.description.len(),
                available: u8::MAX as usize,
            });
        }
        buf[0] = broadcast_core::len::fit_u8(self.description.len(), "self.description")?;
        let mut pos = STREAM_ADESC_LEN_FIELD;
        buf[pos..pos + self.description.len()].copy_from_slice(self.description);
        pos += self.description.len();
        buf[pos..pos + STREAM_SECONDS_LEN].copy_from_slice(&self.duration_seconds.to_be_bytes());
        pos += STREAM_SECONDS_LEN;
        buf[pos..pos + STREAM_MICROS_LEN]
            .copy_from_slice(&self.duration_microseconds.to_be_bytes());
        pos += STREAM_MICROS_LEN;
        buf[pos] = self.audio;
        pos += 1;
        buf[pos] = self.video;
        pos += 1;
        buf[pos] = self.data;
        pos += 1;
        Ok(pos)
    }
}

// ── StreamMessage ─────────────────────────────────────────────────────────────

/// BIOP::StreamMessage — TR 101 202 §4.7.4.3, Table 4.11.
/// `objectKind = "str\0"`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct StreamMessage<'a> {
    /// `objectKey_data`.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub object_key: &'a [u8],
    /// `DSM::Stream::Info_T` parsed from the head of objectInfo.
    pub stream_info: DsmStreamInfo<'a>,
    /// Trailing objectInfo bytes after Info_T (may be empty).
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub object_info_extra: &'a [u8],
    /// Parsed `serviceContextList` entries.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub service_context: Vec<ServiceContext<'a>>,
    /// Tap entries from the message body.
    pub taps: Vec<super::ior::Tap<'a>>,
}

impl<'a> StreamMessage<'a> {
    fn parse_from(bytes: &'a [u8], object_key: &'a [u8], pos: usize, end: usize) -> Result<Self> {
        let mut cur = pos;

        // objectInfo_length (2 bytes)
        let (bsmoi, _) = bytes[cur..end]
            .split_first_chunk::<{ OBJECT_INFO_LEN_FIELD }>()
            .ok_or(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort::new(
                    cur + OBJECT_INFO_LEN_FIELD,
                    end,
                    "StreamMessage objectInfo_length",
                ),
            ))?;
        let obj_info_len = u16::from_be_bytes(*bsmoi) as usize;
        cur += OBJECT_INFO_LEN_FIELD;
        if cur + obj_info_len > end {
            return Err(Error::SectionLengthOverflow {
                declared: obj_info_len,
                available: end - cur,
            });
        }
        let obj_info_start = cur;
        let obj_info_end = cur + obj_info_len;

        // DSM::Stream::Info_T
        let (stream_info, _) = DsmStreamInfo::parse_from(bytes, cur, obj_info_end)?;
        let info_len = stream_info.serialized_len();
        if obj_info_len < info_len {
            return Err(Error::ValueOutOfRange {
                field: "StreamMessage.objectInfo_length",
                reason: "objectInfo too short for DSM::Stream::Info_T",
            });
        }
        let object_info_extra = &bytes[obj_info_start + info_len..obj_info_end];
        cur = obj_info_end;

        // serviceContextList
        let (service_context, next) = parse_service_context_list(bytes, cur, end)?;
        cur = next;

        // messageBody_length (4 bytes)
        let (bsmbl, _) = bytes[cur..end]
            .split_first_chunk::<{ MESSAGE_BODY_LEN_FIELD }>()
            .ok_or(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort::new(
                    cur + MESSAGE_BODY_LEN_FIELD,
                    end,
                    "StreamMessage messageBody_length",
                ),
            ))?;
        let body_len_wire = u32::from_be_bytes(*bsmbl);
        cur += MESSAGE_BODY_LEN_FIELD;
        let body_end = super::span(cur, body_len_wire, end)?.end;

        // taps_count (1 byte)
        if cur + STREAM_TAPS_COUNT_FIELD > body_end {
            return Err(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort::new(
                    cur + STREAM_TAPS_COUNT_FIELD,
                    body_end,
                    "StreamMessage taps_count",
                ),
            ));
        }
        let taps_count = bytes[cur] as usize;
        cur += STREAM_TAPS_COUNT_FIELD;

        let mut taps = Vec::with_capacity(taps_count.min(MAX_ENTRIES_PREALLOC));
        for _ in 0..taps_count {
            let (tap, next) = super::ior::Tap::parse_from(bytes, cur, body_end)?;
            taps.push(tap);
            cur = next;
        }

        Ok(StreamMessage {
            object_key,
            stream_info,
            object_info_extra,
            service_context,
            taps,
        })
    }

    fn body_len(&self) -> usize {
        let taps_len: usize = self.taps.iter().map(|t| t.serialized_len()).sum();
        STREAM_TAPS_COUNT_FIELD + taps_len
    }

    fn obj_info_len(&self) -> usize {
        self.stream_info.serialized_len() + self.object_info_extra.len()
    }

    fn serialized_len_inner(&self) -> usize {
        OBJECT_KEY_LEN_FIELD
            + self.object_key.len()
            + OBJECT_KIND_LEN_FIELD
            + OBJECT_KIND_DATA_LEN
            + OBJECT_INFO_LEN_FIELD
            + self.obj_info_len()
            + service_context_list_len(&self.service_context)
            + MESSAGE_BODY_LEN_FIELD
            + self.body_len()
    }

    /// Total serialized length including the 12-byte BIOP header.
    pub fn serialized_len_total(&self) -> usize {
        BIOP_HEADER_LEN + self.serialized_len_inner()
    }

    fn serialize_into_buf(&self, buf: &mut [u8]) -> Result<usize> {
        let inner_len = self.serialized_len_inner();
        let total = BIOP_HEADER_LEN + inner_len;
        need_out(buf, total, "StreamMessage")?;
        write_biop_header(buf, broadcast_core::len::fit_u32(inner_len, "messageSize")?);
        let mut pos = BIOP_HEADER_LEN;

        // objectKey
        buf[pos] = broadcast_core::len::fit_u8(self.object_key.len(), "self.object_key")?;
        pos += OBJECT_KEY_LEN_FIELD;
        buf[pos..pos + self.object_key.len()].copy_from_slice(self.object_key);
        pos += self.object_key.len();

        // objectKind = "str\0"
        buf[pos..pos + OBJECT_KIND_LEN_FIELD]
            .copy_from_slice(&(OBJECT_KIND_DATA_LEN as u32).to_be_bytes());
        pos += OBJECT_KIND_LEN_FIELD;
        buf[pos..pos + OBJECT_KIND_DATA_LEN].copy_from_slice(b"str\0");
        pos += OBJECT_KIND_DATA_LEN;

        // objectInfo_length
        let oi_len = broadcast_core::len::fit_u16(self.obj_info_len(), "objectInfo_length")?;
        buf[pos..pos + OBJECT_INFO_LEN_FIELD].copy_from_slice(&oi_len.to_be_bytes());
        pos += OBJECT_INFO_LEN_FIELD;

        // Info_T
        let written = self.stream_info.serialize_into_buf(&mut buf[pos..])?;
        pos += written;

        // object_info_extra
        buf[pos..pos + self.object_info_extra.len()].copy_from_slice(self.object_info_extra);
        pos += self.object_info_extra.len();

        // serviceContextList
        pos += write_service_context_list(&mut buf[pos..], &self.service_context)?;

        // messageBody_length
        let bl = broadcast_core::len::fit_u32(self.body_len(), "messageBody_length")?;
        buf[pos..pos + MESSAGE_BODY_LEN_FIELD].copy_from_slice(&bl.to_be_bytes());
        pos += MESSAGE_BODY_LEN_FIELD;

        // taps_count
        if self.taps.len() > u8::MAX as usize {
            return Err(Error::SectionLengthOverflow {
                declared: self.taps.len(),
                available: u8::MAX as usize,
            });
        }
        buf[pos] = broadcast_core::len::fit_u8(self.taps.len(), "self.taps")?;
        pos += STREAM_TAPS_COUNT_FIELD;
        for tap in &self.taps {
            let written = tap.serialize_into_buf(&mut buf[pos..])?;
            pos += written;
        }

        Ok(total)
    }
}

// ── StreamEventMessage ────────────────────────────────────────────────────────

/// BIOP::StreamEventMessage — TR 101 202 §4.7.4.5, Table 4.13.
/// `objectKind = "ste\0"`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct StreamEventMessage<'a> {
    /// `objectKey_data`.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub object_key: &'a [u8],
    /// `DSM::Stream::Info_T` parsed from the head of objectInfo.
    pub stream_info: DsmStreamInfo<'a>,
    /// Event names from `DSM::Event::EventList_T` (each = raw `eventName_data` bytes,
    /// without the length prefix).
    pub event_names: Vec<&'a [u8]>,
    /// Trailing objectInfo bytes after Info_T and EventList_T (may be empty).
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub object_info_extra: &'a [u8],
    /// Parsed `serviceContextList` entries.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub service_context: Vec<ServiceContext<'a>>,
    /// Tap entries from the message body.
    pub taps: Vec<super::ior::Tap<'a>>,
    /// `eventId` values — one per `event_names` entry.
    pub event_ids: Vec<u16>,
}

impl<'a> StreamEventMessage<'a> {
    fn parse_from(bytes: &'a [u8], object_key: &'a [u8], pos: usize, end: usize) -> Result<Self> {
        let mut cur = pos;

        // objectInfo_length (2 bytes)
        let (bseoi, _) = bytes[cur..end]
            .split_first_chunk::<{ OBJECT_INFO_LEN_FIELD }>()
            .ok_or(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort::new(
                    cur + OBJECT_INFO_LEN_FIELD,
                    end,
                    "StreamEventMessage objectInfo_length",
                ),
            ))?;
        let obj_info_len = u16::from_be_bytes(*bseoi) as usize;
        cur += OBJECT_INFO_LEN_FIELD;
        if cur + obj_info_len > end {
            return Err(Error::SectionLengthOverflow {
                declared: obj_info_len,
                available: end - cur,
            });
        }
        let obj_info_end = cur + obj_info_len;

        // DSM::Stream::Info_T
        let (stream_info, next_cur) = DsmStreamInfo::parse_from(bytes, cur, obj_info_end)?;
        cur = next_cur;

        // DSM::Event::EventList_T: eventNames_count (2 bytes)
        let (benc, _) = bytes[cur..obj_info_end]
            .split_first_chunk::<{ STREAM_EVENT_NAMES_COUNT_FIELD }>()
            .ok_or(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort::new(
                    cur + STREAM_EVENT_NAMES_COUNT_FIELD,
                    obj_info_end,
                    "StreamEventMessage eventNames_count",
                ),
            ))?;
        let event_names_count = u16::from_be_bytes(*benc) as usize;
        cur += STREAM_EVENT_NAMES_COUNT_FIELD;

        let mut event_names = Vec::with_capacity(event_names_count.min(MAX_EVENT_PREALLOC));
        for _ in 0..event_names_count {
            if cur + STREAM_EVENT_NAME_LEN_FIELD > obj_info_end {
                return Err(Error::BufferTooShort(
                    broadcast_core::error::BufferTooShort::new(
                        cur + STREAM_EVENT_NAME_LEN_FIELD,
                        obj_info_end,
                        "StreamEventMessage eventName_length",
                    ),
                ));
            }
            let name_len = bytes[cur] as usize;
            cur += STREAM_EVENT_NAME_LEN_FIELD;
            if cur + name_len > obj_info_end {
                return Err(Error::SectionLengthOverflow {
                    declared: name_len,
                    available: obj_info_end - cur,
                });
            }
            event_names.push(&bytes[cur..cur + name_len]);
            cur += name_len;
        }

        // trailing objectInfo extra
        let object_info_extra = &bytes[cur..obj_info_end];
        cur = obj_info_end;

        // serviceContextList
        let (service_context, next) = parse_service_context_list(bytes, cur, end)?;
        cur = next;

        // messageBody_length (4 bytes)
        let (bsebl, _) = bytes[cur..end]
            .split_first_chunk::<{ MESSAGE_BODY_LEN_FIELD }>()
            .ok_or(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort::new(
                    cur + MESSAGE_BODY_LEN_FIELD,
                    end,
                    "StreamEventMessage messageBody_length",
                ),
            ))?;
        let body_len_wire = u32::from_be_bytes(*bsebl);
        cur += MESSAGE_BODY_LEN_FIELD;
        let body_end = super::span(cur, body_len_wire, end)?.end;

        // taps_count (1 byte)
        if cur + STREAM_TAPS_COUNT_FIELD > body_end {
            return Err(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort::new(
                    cur + STREAM_TAPS_COUNT_FIELD,
                    body_end,
                    "StreamEventMessage taps_count",
                ),
            ));
        }
        let taps_count = bytes[cur] as usize;
        cur += STREAM_TAPS_COUNT_FIELD;

        let mut taps = Vec::with_capacity(taps_count.min(MAX_ENTRIES_PREALLOC));
        for _ in 0..taps_count {
            let (tap, next) = super::ior::Tap::parse_from(bytes, cur, body_end)?;
            taps.push(tap);
            cur = next;
        }

        // eventIds_count (1 byte) — must equal eventNames_count
        if cur + STREAM_EVENT_IDS_COUNT_FIELD > body_end {
            return Err(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort::new(
                    cur + STREAM_EVENT_IDS_COUNT_FIELD,
                    body_end,
                    "StreamEventMessage eventIds_count",
                ),
            ));
        }
        let event_ids_count = bytes[cur] as usize;
        cur += STREAM_EVENT_IDS_COUNT_FIELD;
        if event_ids_count != event_names_count {
            return Err(Error::ValueOutOfRange {
                field: "StreamEventMessage.eventIds_count",
                reason: "eventIds_count must equal eventNames_count",
            });
        }

        let mut event_ids = Vec::with_capacity(event_ids_count.min(MAX_EVENT_PREALLOC));
        for _ in 0..event_ids_count {
            let (bei, _) = bytes[cur..body_end]
                .split_first_chunk::<{ STREAM_EVENT_ID_LEN }>()
                .ok_or(Error::BufferTooShort(
                    broadcast_core::error::BufferTooShort::new(
                        cur + STREAM_EVENT_ID_LEN,
                        body_end,
                        "StreamEventMessage eventId",
                    ),
                ))?;
            event_ids.push(u16::from_be_bytes(*bei));
            cur += STREAM_EVENT_ID_LEN;
        }

        let _ = cur; // consumed
        Ok(StreamEventMessage {
            object_key,
            stream_info,
            event_names,
            object_info_extra,
            service_context,
            taps,
            event_ids,
        })
    }

    /// Byte count of the EventList_T block as written on the wire.
    fn event_list_wire_len(&self) -> usize {
        let names_len: usize = self
            .event_names
            .iter()
            .map(|n| STREAM_EVENT_NAME_LEN_FIELD + n.len())
            .sum();
        STREAM_EVENT_NAMES_COUNT_FIELD + names_len
    }

    fn body_len(&self) -> usize {
        let taps_len: usize = self.taps.iter().map(|t| t.serialized_len()).sum();
        STREAM_TAPS_COUNT_FIELD
            + taps_len
            + STREAM_EVENT_IDS_COUNT_FIELD
            + self.event_ids.len() * STREAM_EVENT_ID_LEN
    }

    fn obj_info_len(&self) -> usize {
        self.stream_info.serialized_len()
            + self.event_list_wire_len()
            + self.object_info_extra.len()
    }

    fn serialized_len_inner(&self) -> usize {
        OBJECT_KEY_LEN_FIELD
            + self.object_key.len()
            + OBJECT_KIND_LEN_FIELD
            + OBJECT_KIND_DATA_LEN
            + OBJECT_INFO_LEN_FIELD
            + self.obj_info_len()
            + service_context_list_len(&self.service_context)
            + MESSAGE_BODY_LEN_FIELD
            + self.body_len()
    }

    /// Total serialized length including the 12-byte BIOP header.
    pub fn serialized_len_total(&self) -> usize {
        BIOP_HEADER_LEN + self.serialized_len_inner()
    }

    fn serialize_into_buf(&self, buf: &mut [u8]) -> Result<usize> {
        let inner_len = self.serialized_len_inner();
        let total = BIOP_HEADER_LEN + inner_len;
        need_out(buf, total, "StreamEventMessage")?;
        write_biop_header(buf, broadcast_core::len::fit_u32(inner_len, "messageSize")?);
        let mut pos = BIOP_HEADER_LEN;

        // objectKey
        buf[pos] = broadcast_core::len::fit_u8(self.object_key.len(), "self.object_key")?;
        pos += OBJECT_KEY_LEN_FIELD;
        buf[pos..pos + self.object_key.len()].copy_from_slice(self.object_key);
        pos += self.object_key.len();

        // objectKind = "ste\0"
        buf[pos..pos + OBJECT_KIND_LEN_FIELD]
            .copy_from_slice(&(OBJECT_KIND_DATA_LEN as u32).to_be_bytes());
        pos += OBJECT_KIND_LEN_FIELD;
        buf[pos..pos + OBJECT_KIND_DATA_LEN].copy_from_slice(b"ste\0");
        pos += OBJECT_KIND_DATA_LEN;

        // objectInfo_length
        let oi_len = broadcast_core::len::fit_u16(self.obj_info_len(), "objectInfo_length")?;
        buf[pos..pos + OBJECT_INFO_LEN_FIELD].copy_from_slice(&oi_len.to_be_bytes());
        pos += OBJECT_INFO_LEN_FIELD;

        // Info_T
        let written = self.stream_info.serialize_into_buf(&mut buf[pos..])?;
        pos += written;

        // EventList_T: eventNames_count (2 bytes)
        if self.event_names.len() > u16::MAX as usize {
            return Err(Error::SectionLengthOverflow {
                declared: self.event_names.len(),
                available: u16::MAX as usize,
            });
        }
        buf[pos..pos + STREAM_EVENT_NAMES_COUNT_FIELD].copy_from_slice(
            &broadcast_core::len::fit_u16(self.event_names.len(), "self.event_names")?
                .to_be_bytes(),
        );
        pos += STREAM_EVENT_NAMES_COUNT_FIELD;
        for name in &self.event_names {
            if name.len() > u8::MAX as usize {
                return Err(Error::SectionLengthOverflow {
                    declared: name.len(),
                    available: u8::MAX as usize,
                });
            }
            buf[pos] = broadcast_core::len::fit_u8(name.len(), "name")?;
            pos += STREAM_EVENT_NAME_LEN_FIELD;
            buf[pos..pos + name.len()].copy_from_slice(name);
            pos += name.len();
        }

        // object_info_extra
        buf[pos..pos + self.object_info_extra.len()].copy_from_slice(self.object_info_extra);
        pos += self.object_info_extra.len();

        // serviceContextList
        pos += write_service_context_list(&mut buf[pos..], &self.service_context)?;

        // messageBody_length
        let bl = broadcast_core::len::fit_u32(self.body_len(), "messageBody_length")?;
        buf[pos..pos + MESSAGE_BODY_LEN_FIELD].copy_from_slice(&bl.to_be_bytes());
        pos += MESSAGE_BODY_LEN_FIELD;

        // taps_count
        if self.taps.len() > u8::MAX as usize {
            return Err(Error::SectionLengthOverflow {
                declared: self.taps.len(),
                available: u8::MAX as usize,
            });
        }
        buf[pos] = broadcast_core::len::fit_u8(self.taps.len(), "self.taps")?;
        pos += STREAM_TAPS_COUNT_FIELD;
        for tap in &self.taps {
            let written = tap.serialize_into_buf(&mut buf[pos..])?;
            pos += written;
        }

        // eventIds_count (1 byte) + eventIds
        if self.event_ids.len() > u8::MAX as usize {
            return Err(Error::SectionLengthOverflow {
                declared: self.event_ids.len(),
                available: u8::MAX as usize,
            });
        }
        buf[pos] = broadcast_core::len::fit_u8(self.event_ids.len(), "self.event_ids")?;
        pos += STREAM_EVENT_IDS_COUNT_FIELD;
        for &id in &self.event_ids {
            buf[pos..pos + STREAM_EVENT_ID_LEN].copy_from_slice(&id.to_be_bytes());
            pos += STREAM_EVENT_ID_LEN;
        }

        Ok(total)
    }
}

// ── BiopMessage ───────────────────────────────────────────────────────────────

/// A parsed BIOP message — discriminated by `objectKind`.
/// TR 101 202 §4.7.4.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum BiopMessage<'a> {
    /// `"dir\0"` — DSM::DirectoryMessage.
    Directory(DirectoryMessage<'a>),
    /// `"fil\0"` — DSM::FileMessage.
    File(FileMessage<'a>),
    /// `"srg\0"` — DSM::ServiceGatewayMessage (same wire format as Directory).
    ServiceGateway(DirectoryMessage<'a>),
    /// `"str\0"` — DSM::StreamMessage.
    Stream(StreamMessage<'a>),
    /// `"ste\0"` — BIOP::StreamEventMessage.
    StreamEvent(StreamEventMessage<'a>),
}

impl<'a> BiopMessage<'a> {
    fn serialized_len_total(&self) -> usize {
        match self {
            Self::Directory(d) | Self::ServiceGateway(d) => d.serialized_len_total(),
            Self::File(f) => f.serialized_len_total(),
            Self::Stream(s) => s.serialized_len_total(),
            Self::StreamEvent(se) => se.serialized_len_total(),
        }
    }
}

impl<'a> ParsePrefix<'a> for BiopMessage<'a> {
    type Error = Error;

    /// Parse one BIOP message from `bytes` starting at offset 0.
    ///
    /// Returns `(message, consumed)` where `consumed` is exactly
    /// `12 + message_size` (the number of bytes consumed from `bytes`).
    fn parse_prefix(bytes: &'a [u8]) -> Result<(Self, usize)> {
        let (object_key, kind_bytes, message_size, pos) = parse_biop_header(bytes)?;
        let consumed = BIOP_HEADER_LEN + message_size;
        let end = consumed;

        let msg = match &kind_bytes {
            b"dir\0" => {
                let dm = DirectoryMessage::parse_from(bytes, object_key, kind_bytes, pos, end)?;
                BiopMessage::Directory(dm)
            }
            b"srg\0" => {
                let dm = DirectoryMessage::parse_from(bytes, object_key, kind_bytes, pos, end)?;
                BiopMessage::ServiceGateway(dm)
            }
            b"fil\0" => {
                let fm = FileMessage::parse_from(bytes, object_key, pos, end)?;
                BiopMessage::File(fm)
            }
            b"str\0" => {
                let sm = StreamMessage::parse_from(bytes, object_key, pos, end)?;
                BiopMessage::Stream(sm)
            }
            b"ste\0" => {
                let se = StreamEventMessage::parse_from(bytes, object_key, pos, end)?;
                BiopMessage::StreamEvent(se)
            }
            _ => {
                return Err(Error::ValueOutOfRange {
                    field: "BiopMessage.objectKind",
                    reason: "unknown BIOP objectKind",
                });
            }
        };

        Ok((msg, consumed))
    }
}

impl Serialize for BiopMessage<'_> {
    type Error = crate::error::Error;

    fn serialized_len(&self) -> usize {
        self.serialized_len_total()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len_total();
        need_out(buf, len, "BiopMessage")?;
        match self {
            Self::Directory(d) | Self::ServiceGateway(d) => {
                d.serialize_into_buf(buf)?;
            }
            Self::File(f) => {
                f.serialize_into_buf(buf)?;
            }
            Self::Stream(s) => {
                s.serialize_into_buf(buf)?;
            }
            Self::StreamEvent(se) => {
                se.serialize_into_buf(buf)?;
            }
        }
        Ok(len)
    }
}

// ── ModuleInfo ────────────────────────────────────────────────────────────────

/// BIOP::ModuleInfo — carried in the DII `moduleInfoBytes`.
/// TR 101 202 §4.7.5.1, Table 4.14.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ModuleInfo<'a> {
    /// `ModuleTimeOut` — µs to time out acquisition of all blocks.
    pub module_timeout: u32,
    /// `BlockTimeOut` — µs to time out the next block.
    pub block_timeout: u32,
    /// `MinBlockTime` — min µs between two blocks.
    pub min_block_time: u32,
    /// BIOP::Tap entries (≥1 BIOP_OBJECT_USE tap).
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub taps: Vec<super::ior::Tap<'a>>,
    /// `userInfo` descriptor loop, walked in the DVB data-carousel tag space
    /// (EN 301 192 Table 48) — typed via
    /// [`CarouselDescriptorLoop::iter`] / [`AnyCarouselDescriptor`]; unallocated
    /// tags (e.g. the MHP `label` 0x70 / `caching_priority` 0x71) surface as
    /// `Unknown { tag, body }`.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub user_info: CarouselDescriptorLoop<'a>,
}

impl ModuleInfo<'_> {
    /// Iterate over the raw `(tag, body)` pairs of the `userInfo` loop
    /// without typed parsing.
    pub fn descriptors(&self) -> impl Iterator<Item = (u8, &[u8])> {
        self.user_info.raw_tags()
    }

    /// Return the `compressed_module_descriptor` (tag 0x09) from the userInfo
    /// loop, if present. `Some(Err(_))` if a matching tag's body is malformed
    /// (not the 5 bytes of Table 59).
    pub fn compressed_module_descriptor(&self) -> Option<Result<CompressedModuleDescriptor>> {
        self.user_info.iter().find_map(|d| match d {
            Ok(AnyCarouselDescriptor::CompressedModule(c)) => Some(Ok(c)),
            Err(
                e @ Error::InvalidDescriptor {
                    tag: crate::descriptors::carousel::compressed_module::TAG,
                    ..
                },
            ) => Some(Err(e)),
            Ok(_) | Err(_) => None,
        })
    }
}

impl<'a> Parse<'a> for ModuleInfo<'a> {
    type Error = crate::error::Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let end = bytes.len();
        let mi_fixed_len = MODULE_INFO_FIXED + MODULE_TAPS_COUNT_FIELD;
        let (mi_hdr, _) = bytes
            .split_first_chunk::<{ MODULE_INFO_FIXED + MODULE_TAPS_COUNT_FIELD }>()
            .ok_or(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort::new(
                    mi_fixed_len,
                    end,
                    "ModuleInfo fixed fields",
                ),
            ))?;
        let module_timeout = crate::wire::be_u32(mi_hdr, MODULE_TIMEOUT_OFFSET, "ModuleTimeOut")?;
        let block_timeout =
            crate::wire::be_u32(mi_hdr, MODULE_BLOCK_TIMEOUT_OFFSET, "BlockTimeOut")?;
        let min_block_time =
            crate::wire::be_u32(mi_hdr, MODULE_MIN_BLOCK_TIME_OFFSET, "MinBlockTime")?;
        let taps_count = mi_hdr[MODULE_TAPS_COUNT_OFFSET] as usize;
        let mut pos = MODULE_INFO_FIXED + MODULE_TAPS_COUNT_FIELD;

        let mut taps = Vec::with_capacity(taps_count.min(MAX_MODULE_TAPS_PREALLOC));
        for _ in 0..taps_count {
            let (tap, next) = super::ior::Tap::parse_from(bytes, pos, end)?;
            taps.push(tap);
            pos = next;
        }

        if pos + MODULE_USER_INFO_LEN_FIELD > end {
            return Err(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort::new(
                    pos + MODULE_USER_INFO_LEN_FIELD,
                    end,
                    "ModuleInfo UserInfoLength",
                ),
            ));
        }
        let user_info_len = bytes[pos] as usize;
        pos += MODULE_USER_INFO_LEN_FIELD;
        if pos + user_info_len > end {
            return Err(Error::SectionLengthOverflow {
                declared: user_info_len,
                available: end - pos,
            });
        }
        let user_info = CarouselDescriptorLoop::new(&bytes[pos..pos + user_info_len]);

        Ok(ModuleInfo {
            module_timeout,
            block_timeout,
            min_block_time,
            taps,
            user_info,
        })
    }
}

impl Serialize for ModuleInfo<'_> {
    type Error = crate::error::Error;

    fn serialized_len(&self) -> usize {
        let taps_len: usize = self.taps.iter().map(|t| t.serialized_len()).sum();
        MODULE_INFO_FIXED
            + MODULE_TAPS_COUNT_FIELD
            + taps_len
            + MODULE_USER_INFO_LEN_FIELD
            + self.user_info.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "ModuleInfo")?;
        buf[0..4].copy_from_slice(&self.module_timeout.to_be_bytes());
        buf[4..8].copy_from_slice(&self.block_timeout.to_be_bytes());
        buf[8..12].copy_from_slice(&self.min_block_time.to_be_bytes());
        if self.taps.len() > u8::MAX as usize {
            return Err(Error::SectionLengthOverflow {
                declared: self.taps.len(),
                available: u8::MAX as usize,
            });
        }
        buf[MODULE_TAPS_COUNT_OFFSET] = broadcast_core::len::fit_u8(self.taps.len(), "self.taps")?;
        let mut pos = MODULE_INFO_FIXED + MODULE_TAPS_COUNT_FIELD;
        for tap in &self.taps {
            let written = tap.serialize_into_buf(&mut buf[pos..])?;
            pos += written;
        }
        let user_info_len = broadcast_core::len::fit_u8(self.user_info.len(), "UserInfoLength")?;
        buf[pos] = user_info_len;
        pos += MODULE_USER_INFO_LEN_FIELD;
        buf[pos..pos + self.user_info.len()].copy_from_slice(self.user_info.raw());
        pos += self.user_info.len();
        Ok(pos)
    }
}

/// Ceiling on the decompressed size of a `compressed_module_descriptor`
/// payload (TR 101 202 §4.6.6.10 / EN 301 192 §10.2.11), used by
/// [`decompress_zlib`]. 64 MiB is generously above any real DSM-CC carousel
/// module — broadcast object-carousel delivery is MTU/bandwidth-bound, so a
/// module anywhere near this size is not a realistic broadcast — while still
/// bounding the allocation a corrupt or oversized zlib stream can force.
#[cfg(feature = "flate2")]
pub const MAX_DECOMPRESSED_MODULE_SIZE: usize = 64 * 1024 * 1024;

/// The [`Limit`] [`decompress_zlib`] applies: [`MAX_DECOMPRESSED_MODULE_SIZE`]
/// named for the document it bounds.
#[cfg(feature = "flate2")]
pub const MAX_DECOMPRESSED_MODULE_LIMIT: Limit = Limit::new(
    "decompressed carousel module",
    MAX_DECOMPRESSED_MODULE_SIZE as u64,
);

/// Decompress a zlib-encoded module payload, stopping once the output would
/// exceed `limit`.
///
/// Uses [`flate2`](https://crates.io/crates/flate2) (optional feature `flate2`)
/// and the workspace's one bounded read ([`broadcast_common::bounded`]): a
/// stream that would inflate past the limit is caught after reading one byte
/// beyond it, rather than after allocating the full (potentially
/// many-gigabyte) output. Returns an error if the zlib stream is invalid, or
/// [`Error::TooLarge`] naming the limit the decompressed output exceeded.
#[cfg(feature = "flate2")]
pub fn decompress_zlib_bounded(data: &[u8], limit: Limit) -> Result<Vec<u8>> {
    use broadcast_common::bounded::{BoundedReadError, read_bounded};

    read_bounded(flate2::read::ZlibDecoder::new(data), limit).map_err(|error| match error {
        BoundedReadError::TooLarge {
            limit_name,
            limit_bytes,
            ..
        } => Error::TooLarge {
            limit_name,
            limit_bytes,
        },
        BoundedReadError::Io(error) => {
            Error::InvalidField(broadcast_core::error::InvalidField::new(
                "compressed_module_descriptor body",
                if error.kind() == std::io::ErrorKind::InvalidData {
                    "zlib decompression failed: invalid data"
                } else {
                    "zlib decompression failed"
                },
            ))
        }
        _ => Error::InvalidField(broadcast_core::error::InvalidField::new(
            "compressed_module_descriptor body",
            "zlib decompression failed",
        )),
    })
}

/// Decompress a zlib-encoded module payload.
///
/// Uses [`flate2`](https://crates.io/crates/flate2) (optional feature `flate2`).
/// Bounded by [`MAX_DECOMPRESSED_MODULE_LIMIT`] — see
/// [`decompress_zlib_bounded`] for the general form (e.g. when a
/// `carousel_identifier_descriptor`'s declared `OriginalSize` is available
/// and should be used as a tighter cap). Returns the decompressed bytes, or
/// an error if the zlib stream is invalid or the output exceeds the cap.
#[cfg(feature = "flate2")]
pub fn decompress_zlib(data: &[u8]) -> Result<Vec<u8>> {
    decompress_zlib_bounded(data, MAX_DECOMPRESSED_MODULE_LIMIT)
}

// ── ServiceGatewayInfo ────────────────────────────────────────────────────────

/// BIOP::ServiceGatewayInfo — the DSI `privateData` for an object carousel.
/// TR 101 202 §4.7.5.2, Table 4.15.
///
/// Parse with [`ServiceGatewayInfo::parse`]; serialize with [`ServiceGatewayInfo::to_bytes`].
/// The round-trip `to_bytes() == dsi.private_data` is a hard project invariant.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ServiceGatewayInfo<'a> {
    /// IOR of the ServiceGateway object.
    pub ior: Ior<'a>,
    /// Parsed `Tap() × downloadTaps_count` list (r02-W12).
    /// In practice `downloadTaps_count` is typically 0, making this empty.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub download_taps: Vec<Tap<'a>>,
    /// Parsed `serviceContextList` entries.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub service_context: Vec<ServiceContext<'a>>,
    /// `userInfo` descriptor loop bytes.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub user_info: &'a [u8],
}

impl<'a> ServiceGatewayInfo<'a> {
    /// Parse the DSI `privateData` bytes as a ServiceGatewayInfo.
    pub fn parse(bytes: &'a [u8]) -> Result<Self> {
        let end = bytes.len();
        // `parse_at` reports exactly how many bytes the IOR consumed —
        // `bytes` continues past it with downloadTaps/serviceContext/
        // userInfo, so `Ior::parse` (which requires full consumption)
        // cannot be used here (r02-W7).
        let (ior, mut pos) = Ior::parse_prefix(bytes)?;

        // downloadTaps: count(1) + taps (raw, count × variable)
        // We preserve the entire block raw: start at pos (count byte), walk past taps.
        if pos + SGI_DOWNLOAD_TAPS_COUNT_FIELD > end {
            return Err(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort::new(
                    pos + SGI_DOWNLOAD_TAPS_COUNT_FIELD,
                    end,
                    "ServiceGatewayInfo downloadTaps_count",
                ),
            ));
        }
        let tap_count = bytes[pos] as usize;
        pos += SGI_DOWNLOAD_TAPS_COUNT_FIELD;
        let mut download_taps = Vec::with_capacity(tap_count);
        for _ in 0..tap_count {
            let (tap, next) = Tap::parse_from(bytes, pos, end)?;
            download_taps.push(tap);
            pos = next;
        }

        // serviceContextList (raw)
        let (service_context, next) = parse_service_context_list(bytes, pos, end)?;
        pos = next;

        // userInfoLength (2 bytes, 16-bit) + userInfo_data
        let (buil, _) = bytes[pos..end]
            .split_first_chunk::<{ SGI_USER_INFO_LEN_FIELD }>()
            .ok_or(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort::new(
                    pos + SGI_USER_INFO_LEN_FIELD,
                    end,
                    "ServiceGatewayInfo userInfoLength",
                ),
            ))?;
        let ui_len = u16::from_be_bytes(*buil) as usize;
        pos += SGI_USER_INFO_LEN_FIELD;
        if pos + ui_len > end {
            return Err(Error::SectionLengthOverflow {
                declared: ui_len,
                available: end - pos,
            });
        }
        let user_info = &bytes[pos..pos + ui_len];

        Ok(ServiceGatewayInfo {
            ior,
            download_taps,
            service_context,
            user_info,
        })
    }

    /// Serialize to an owned byte vector.  The result MUST equal the original
    /// `dsi.private_data` bytes byte-for-byte.
    ///
    /// # Errors
    ///
    /// Returns an error instead of panicking or silently truncating when
    /// `service_context` has more than 255 entries or an entry over 65,535
    /// bytes, or `user_info` is over 65,535 bytes (r02-W11).
    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        let mut buf = vec![0u8; self.serialized_len()];
        self.serialize_into(&mut buf)?;
        Ok(buf)
    }
}

impl<'a> Serialize for ServiceGatewayInfo<'a> {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        self.ior.serialized_len()
            + SGI_DOWNLOAD_TAPS_COUNT_FIELD
            + self
                .download_taps
                .iter()
                .map(Tap::serialized_len)
                .sum::<usize>()
            + service_context_list_len(&self.service_context)
            + SGI_USER_INFO_LEN_FIELD
            + self.user_info.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "ServiceGatewayInfo")?;
        let mut pos = self.ior.serialize_into(buf)?;
        buf[pos] = broadcast_core::len::fit_u8(self.download_taps.len(), "downloadTaps_count")?;
        pos += SGI_DOWNLOAD_TAPS_COUNT_FIELD;
        for tap in &self.download_taps {
            pos += tap.serialize_into_buf(&mut buf[pos..])?;
        }
        pos += write_service_context_list(&mut buf[pos..], &self.service_context)?;
        let user_info_len = broadcast_core::len::fit_u16(
            self.user_info.len(),
            "ServiceGatewayInfo userInfo length",
        )?;
        buf[pos..pos + SGI_USER_INFO_LEN_FIELD].copy_from_slice(&user_info_len.to_be_bytes());
        pos += SGI_USER_INFO_LEN_FIELD;
        buf[pos..pos + self.user_info.len()].copy_from_slice(self.user_info);
        pos += self.user_info.len();
        Ok(pos)
    }
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use broadcast_core::Parse;

    /// Build a simple FileMessage around a buffer of bytes.
    fn sample_file_message(key: &'static [u8], content: &'static [u8]) -> BiopMessage<'static> {
        BiopMessage::File(FileMessage {
            object_key: key,
            content_size: content.len() as u64,
            object_info_extra: &[],
            service_context: vec![],
            content,
        })
    }

    /// Build a minimal DirectoryMessage.
    fn sample_dir_message() -> BiopMessage<'static> {
        use crate::carousel::biop::ior::{
            BiopProfileBody, ConnBinder, ObjectLocation, TaggedProfile,
        };
        let ior = crate::carousel::biop::ior::Ior {
            type_id: b"fil\0",
            profiles: vec![TaggedProfile::Biop(BiopProfileBody {
                object_location: ObjectLocation {
                    carousel_id: 0xAB,
                    module_id: 2,
                    version_major: 1,
                    version_minor: 0,
                    object_key: &[0x02],
                },
                conn_binder: ConnBinder { taps: vec![] },
                extra: vec![],
            })],
        };
        BiopMessage::Directory(DirectoryMessage {
            object_kind: *b"dir\0",
            object_key: &[0x01],
            object_info: &[],
            service_context: vec![],
            bindings: vec![Binding {
                name: vec![NameComponent {
                    id: b"index.html",
                    kind: b"fil\0",
                }],
                binding_type: BindingType::NObject,
                ior,
                object_info: &[],
            }],
        })
    }

    #[test]
    fn file_message_round_trip() {
        let content: &[u8] = b"Hello, BIOP!";
        let msg = sample_file_message(&[0x01], content);
        let mut buf = vec![0u8; msg.serialized_len()];
        msg.serialize_into(&mut buf).unwrap();
        let (parsed, consumed) = BiopMessage::parse_prefix(&buf).unwrap();
        assert_eq!(consumed, buf.len());
        assert_eq!(parsed, msg);
        // byte-exact re-serialize
        let mut buf2 = vec![0u8; parsed.serialized_len()];
        parsed.serialize_into(&mut buf2).unwrap();
        assert_eq!(buf, buf2);
    }

    #[test]
    fn directory_message_round_trip() {
        let msg = sample_dir_message();
        let mut buf = vec![0u8; msg.serialized_len()];
        msg.serialize_into(&mut buf).unwrap();
        let (parsed, consumed) = BiopMessage::parse_prefix(&buf).unwrap();
        assert_eq!(consumed, buf.len());
        assert_eq!(parsed, msg);
        let mut buf2 = vec![0u8; parsed.serialized_len()];
        parsed.serialize_into(&mut buf2).unwrap();
        assert_eq!(buf, buf2, "Directory message byte-exact re-serialize");
    }

    #[test]
    fn module_info_round_trip() {
        use crate::carousel::biop::ior::Tap;
        let info = ModuleInfo {
            module_timeout: 0x00FFFFFF,
            block_timeout: 0x00FFFFFF,
            min_block_time: 0x00000064,
            taps: vec![Tap {
                id: 0,
                use_: 0x0017,
                association_tag: 0x0042,
                selector: &[],
            }],
            user_info: CarouselDescriptorLoop::new(&[]),
        };
        let mut buf = vec![0u8; info.serialized_len()];
        info.serialize_into(&mut buf).unwrap();
        let parsed = ModuleInfo::parse(&buf).unwrap();
        assert_eq!(parsed, info);
        let mut buf2 = vec![0u8; parsed.serialized_len()];
        parsed.serialize_into(&mut buf2).unwrap();
        assert_eq!(buf, buf2, "ModuleInfo byte-exact re-serialize");
    }

    #[test]
    fn module_info_byte_anchor() {
        use crate::carousel::biop::ior::Tap;
        // Hand-built ModuleInfo:
        //   moduleTimeout=0x000F4240, blockTimeout=0x000F4240, minBlockTime=0x00000064
        //   taps_count=1: id=0, use=0x0017, assoc=0x47, selector_length=0
        //   UserInfoLength=0
        #[rustfmt::skip]
        let expected: &[u8] = &[
            0x00, 0x0F, 0x42, 0x40, // moduleTimeout
            0x00, 0x0F, 0x42, 0x40, // blockTimeout
            0x00, 0x00, 0x00, 0x64, // minBlockTime
            0x01,                   // taps_count=1
            0x00, 0x00,             // id=0
            0x00, 0x17,             // use=0x0017
            0x00, 0x47,             // assoc=0x47
            0x00,                   // selector_length=0
            0x00,                   // UserInfoLength=0
        ];
        let info = ModuleInfo {
            module_timeout: 0x000F4240,
            block_timeout: 0x000F4240,
            min_block_time: 0x00000064,
            taps: vec![Tap {
                id: 0,
                use_: 0x0017,
                association_tag: 0x0047,
                selector: &[],
            }],
            user_info: CarouselDescriptorLoop::new(&[]),
        };
        let mut buf = vec![0u8; info.serialized_len()];
        info.serialize_into(&mut buf).unwrap();
        assert_eq!(buf.as_slice(), expected);
        let parsed = ModuleInfo::parse(expected).unwrap();
        assert_eq!(parsed, info);
    }

    #[test]
    fn sgi_byte_anchor_m6() {
        // The 64-byte SGI private_data from the m6 broadcast capture.
        // Independently parsed in the py script above.
        #[rustfmt::skip]
        let raw: &[u8] = &[
            0x00, 0x00, 0x00, 0x04,  // type_id_length=4
            0x73, 0x72, 0x67, 0x00,  // type_id="srg\0"
            0x00, 0x00, 0x00, 0x01,  // taggedProfiles_count=1
            0x49, 0x53, 0x4F, 0x06,  // TAG_BIOP
            0x00, 0x00, 0x00, 0x28,  // profile_data_length=40
            0x00, 0x02,              // byte_order=0, liteComponents_count=2
            0x49, 0x53, 0x4F, 0x50, 0x0A, // TAG_ObjectLocation, len=10
            0x00, 0x00, 0x00, 0xAB,  // carouselId=0xAB
            0x00, 0x01,              // moduleId=1
            0x01, 0x00,              // version 1.0
            0x01, 0x01,              // objectKey_length=1, objectKey=0x01
            0x49, 0x53, 0x4F, 0x40, 0x12, // TAG_ConnBinder, len=18
            0x01,                    // taps_count=1
            0x00, 0x00,              // tap id=0
            0x00, 0x16,              // use=0x0016
            0x00, 0x47,              // association_tag=0x47
            0x0A,                    // selector_length=10
            0x00, 0x01, 0x80, 0x00, 0x00, 0x02, 0xFF, 0xFF, 0xFF, 0xFF,
            0x00,                    // downloadTaps_count=0
            0x00,                    // serviceContextList_count=0
            0x00, 0x00,              // userInfoLength=0
        ];
        assert_eq!(raw.len(), 64);

        let sgi = ServiceGatewayInfo::parse(raw).unwrap();

        // IOR assertions
        assert_eq!(sgi.ior.type_id, b"srg\0");
        assert_eq!(sgi.ior.profiles.len(), 1);
        let bp = sgi.ior.biop_profile().unwrap();
        assert_eq!(bp.object_location.carousel_id, 0xAB);
        assert_eq!(bp.object_location.module_id, 1);
        assert_eq!(bp.object_location.version_major, 1);
        assert_eq!(bp.object_location.version_minor, 0);
        assert_eq!(bp.object_location.object_key, &[0x01]);
        assert_eq!(bp.conn_binder.taps.len(), 1);
        let tap = &bp.conn_binder.taps[0];
        assert_eq!(tap.use_, 0x0016);
        assert_eq!(tap.association_tag, 0x47);
        assert_eq!(tap.transaction_id(), Some(0x80000002));
        assert_eq!(tap.timeout(), Some(0xFFFFFFFF));

        // Byte-exact round-trip
        let out = sgi.to_bytes().unwrap();
        assert_eq!(out.len(), 64, "SGI serialized length");
        assert_eq!(out.as_slice(), raw, "SGI byte-exact round-trip");
    }

    /// Regression for r02-W11: `ServiceGatewayInfo::to_bytes` used to panic
    /// (`.expect("serviceContext fits")`) when `service_context` had more
    /// than 255 entries; it must return an error instead.
    #[test]
    fn service_gateway_info_to_bytes_errors_instead_of_panicking_on_oversized_service_context() {
        let ior = crate::carousel::biop::ior::Ior {
            type_id: b"srg\0",
            profiles: vec![],
        };
        let service_context = (0..=u8::MAX as usize + 1)
            .map(|i| ServiceContext {
                context_id: i as u32,
                data: &[],
            })
            .collect();
        let sgi = ServiceGatewayInfo {
            ior,
            download_taps: Vec::new(),
            service_context,
            user_info: &[],
        };
        let err = sgi.to_bytes().unwrap_err();
        assert!(matches!(err, Error::SectionLengthOverflow { .. }));
    }

    #[cfg(feature = "serde")]
    #[test]
    fn biop_serde_round_trip() {
        let content: &[u8] = b"test content";
        let msg = sample_file_message(&[0x01], content);
        let json = serde_json::to_string(&msg).unwrap();
        assert!(json.contains("content_size"));
    }

    #[cfg(feature = "flate2")]
    #[test]
    fn zlib_round_trip() {
        use flate2::{Compression, write::ZlibEncoder};
        use std::io::Write;

        let original = b"Hello, compressed BIOP world! ".repeat(10);
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&original).unwrap();
        let compressed = encoder.finish().unwrap();

        let decompressed = decompress_zlib(&compressed).unwrap();
        assert_eq!(decompressed.as_slice(), original.as_slice());
    }

    /// `ModuleInfo::compressed_module_descriptor` surfaces the typed fields
    /// through the typed userInfo walk, skips unrelated entries (an unallocated
    /// MHP tag and a CRC32) and reports a malformed 0x09 body as `Some(Err(_))`
    /// (not a panic or a silent `None`).
    #[test]
    fn module_info_compressed_module_descriptor_found_and_typed() {
        #[rustfmt::skip]
        let user_info: &[u8] = &[
            0x71, 0x02, 0x02, 0xFF, // unallocated tag, skipped
            crate::descriptors::carousel::compressed_module::TAG, 0x05, // tag, length=5
            0x00,                   // compression_method
            0x00, 0x00, 0x01, 0x00, // original_size = 256
        ];
        let info = ModuleInfo {
            module_timeout: 0,
            block_timeout: 0,
            min_block_time: 0,
            taps: vec![],
            user_info: CarouselDescriptorLoop::new(user_info),
        };
        let cmd = info.compressed_module_descriptor().unwrap().unwrap();
        assert_eq!(cmd.original_size, 256);
        assert_eq!(cmd.compression_method, 0);

        let bad = ModuleInfo {
            user_info: CarouselDescriptorLoop::new(&[0x09, 0x03, 0x00, 0x00, 0x00]),
            ..info.clone()
        };
        assert!(matches!(
            bad.compressed_module_descriptor().unwrap(),
            Err(Error::InvalidDescriptor { .. })
        ));
        let none = ModuleInfo {
            user_info: CarouselDescriptorLoop::new(&[0x06, 0x01, 0x07]),
            ..info
        };
        assert!(none.compressed_module_descriptor().is_none());
    }

    #[cfg(feature = "flate2")]
    #[test]
    fn decompress_zlib_bounded_huge_limit_is_unbounded() {
        use flate2::{Compression, write::ZlibEncoder};
        use std::io::Write;

        let original = b"Hello, compressed BIOP world! ".repeat(10);
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&original).unwrap();
        let compressed = encoder.finish().unwrap();

        // A limit of `u64::MAX` must not overflow the internal `Take` limit
        // and must return the full decompressed data, not an empty result.
        let decompressed =
            decompress_zlib_bounded(&compressed, Limit::new("test module", u64::MAX)).unwrap();
        assert_eq!(decompressed.as_slice(), original.as_slice());
    }

    #[cfg(feature = "flate2")]
    #[test]
    fn decompress_zlib_bounded_exact_boundary() {
        use flate2::{Compression, write::ZlibEncoder};
        use std::io::Write;

        let original = vec![0x5Au8; 1000];
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&original).unwrap();
        let compressed = encoder.finish().unwrap();

        // Output of exactly the limit is Ok.
        let ok = decompress_zlib_bounded(
            &compressed,
            Limit::new("test module", original.len() as u64),
        )
        .unwrap();
        assert_eq!(ok, original);

        // Output one byte over the limit is Err, naming the limit.
        let err = decompress_zlib_bounded(
            &compressed,
            Limit::new("test module", original.len() as u64 - 1),
        );
        assert_eq!(
            err.err(),
            Some(crate::error::Error::TooLarge {
                limit_name: "test module",
                limit_bytes: original.len() as u64 - 1
            }),
            "output exceeding the limit by exactly 1 byte must return Err"
        );
    }

    // ── StreamMessage tests ───────────────────────────────────────────────────

    #[test]
    fn stream_message_round_trip() {
        use crate::carousel::biop::ior::Tap;
        let msg = BiopMessage::Stream(StreamMessage {
            object_key: &[0x01, 0x02],
            stream_info: DsmStreamInfo {
                description: b"audio stream",
                duration_seconds: -5,
                duration_microseconds: 500,
                audio: 1,
                video: 0,
                data: 0,
            },
            object_info_extra: b"\xDE\xAD",
            service_context: vec![],
            taps: vec![
                Tap {
                    id: 0,
                    use_: 0x0018,
                    association_tag: 0x0010,
                    selector: &[],
                },
                Tap {
                    id: 0,
                    use_: 0x0019,
                    association_tag: 0x0011,
                    selector: &[],
                },
            ],
        });
        let mut buf = vec![0u8; msg.serialized_len()];
        msg.serialize_into(&mut buf).unwrap();
        let (parsed, consumed) = BiopMessage::parse_prefix(&buf).unwrap();
        assert_eq!(consumed, buf.len(), "consumed must equal total buf len");
        assert_eq!(parsed, msg);
        let mut buf2 = vec![0u8; parsed.serialized_len()];
        parsed.serialize_into(&mut buf2).unwrap();
        assert_eq!(buf, buf2, "StreamMessage byte-exact re-serialize");
    }

    #[test]
    fn stream_event_message_round_trip() {
        use crate::carousel::biop::ior::Tap;
        let msg = BiopMessage::StreamEvent(StreamEventMessage {
            object_key: &[0x03],
            stream_info: DsmStreamInfo {
                description: b"event stream",
                duration_seconds: 3600,
                duration_microseconds: 0,
                audio: 0,
                video: 1,
                data: 0,
            },
            event_names: vec![b"play".as_ref(), b"pause".as_ref(), b"stop".as_ref()],
            object_info_extra: &[],
            service_context: vec![],
            taps: vec![Tap {
                id: 0,
                use_: 0x000C,
                association_tag: 0x0020,
                selector: &[],
            }],
            event_ids: vec![0x0001, 0x0002, 0x0003],
        });
        let mut buf = vec![0u8; msg.serialized_len()];
        msg.serialize_into(&mut buf).unwrap();
        let (parsed, consumed) = BiopMessage::parse_prefix(&buf).unwrap();
        assert_eq!(consumed, buf.len(), "consumed must equal total buf len");
        assert_eq!(parsed, msg);
        let mut buf2 = vec![0u8; parsed.serialized_len()];
        parsed.serialize_into(&mut buf2).unwrap();
        assert_eq!(buf, buf2, "StreamEventMessage byte-exact re-serialize");
    }

    #[test]
    fn stream_message_byte_anchor() {
        // Hand-built minimal StreamMessage from Table 4.11:
        //
        // Offset table (from byte 0):
        //  [0..4]   magic = 0x42494F50
        //  [4]      biop_version.major = 0x01
        //  [5]      biop_version.minor = 0x00
        //  [6]      byte_order = 0x00
        //  [7]      message_type = 0x00
        //  [8..12]  message_size = 38
        //  [12]     objectKey_length = 1
        //  [13]     objectKey_data = 0xAB
        //  [14..18] objectKind_length = 4
        //  [18..22] objectKind_data = "str\0"
        //  [22..24] objectInfo_length = 13 (= N6; Info_T = aDesc_len(1)+desc(3)+fixed(9) = 13)
        //    Info_T:
        //    [24]     aDescription_length = 3 (= N2)
        //    [25..28] aDescription_bytes = "vid"
        //    [28..32] duration.aSeconds = 0 (i32 big-endian)
        //    [32..34] duration.aMicroSeconds = 0
        //    [34]     audio = 1
        //    [35]     video = 1
        //    [36]     data = 0
        //    (no trailing objectInfo; N6 - (N2+10) = 13 - 13 = 0)
        //  [37]     serviceContextList_count = 0
        //  [38..42] messageBody_length = 8
        //    [42]     taps_count = 1
        //    [43..45] tap.id = 0
        //    [45..47] tap.use = 0x0018 (BIOP_ES_USE)
        //    [47..49] tap.association_tag = 0x0047
        //    [49]     tap.selector_length = 0
        // Total = 50 bytes
        // message_size = 50 - 12 = 38; objectInfo_length = 1+3+9 = 13
        use crate::carousel::biop::ior::Tap;
        #[rustfmt::skip]
        let expected: &[u8] = &[
            // BIOP header (12 bytes)
            0x42, 0x49, 0x4F, 0x50, // magic "BIOP"
            0x01,                   // major
            0x00,                   // minor
            0x00,                   // byte_order
            0x00,                   // message_type
            0x00, 0x00, 0x00, 0x26, // message_size = 38
            // objectKey (2 bytes)
            0x01,                   // objectKey_length = 1
            0xAB,                   // objectKey_data
            // objectKind (8 bytes)
            0x00, 0x00, 0x00, 0x04, // objectKind_length = 4
            0x73, 0x74, 0x72, 0x00, // "str\0"
            // objectInfo_length (2 bytes) + Info_T (13 bytes)
            0x00, 0x0D,             // objectInfo_length = 13
            0x03,                   // aDescription_length = 3 (= N2)
            0x76, 0x69, 0x64,       // "vid"
            0x00, 0x00, 0x00, 0x00, // duration.aSeconds = 0
            0x00, 0x00,             // duration.aMicroSeconds = 0
            0x01,                   // audio = 1
            0x01,                   // video = 1
            0x00,                   // data = 0
            // serviceContextList_count (1 byte)
            0x00,
            // messageBody_length (4 bytes)
            0x00, 0x00, 0x00, 0x08, // body_len = 8
            // body: taps_count(1) + 1 tap(7)
            0x01,                   // taps_count = 1
            0x00, 0x00,             // tap.id = 0
            0x00, 0x18,             // tap.use = 0x0018
            0x00, 0x47,             // tap.association_tag = 0x47
            0x00,                   // tap.selector_length = 0
        ];
        assert_eq!(expected.len(), 50);
        let expected_msg = BiopMessage::Stream(StreamMessage {
            object_key: &[0xAB],
            stream_info: DsmStreamInfo {
                description: b"vid",
                duration_seconds: 0,
                duration_microseconds: 0,
                audio: 1,
                video: 1,
                data: 0,
            },
            object_info_extra: &[],
            service_context: vec![],
            taps: vec![Tap {
                id: 0,
                use_: 0x0018,
                association_tag: 0x0047,
                selector: &[],
            }],
        });

        // serialize → expected bytes
        let mut buf = vec![0u8; expected_msg.serialized_len()];
        expected_msg.serialize_into(&mut buf).unwrap();
        assert_eq!(
            buf.as_slice(),
            expected,
            "StreamMessage serialize must match byte anchor"
        );

        // parse expected bytes → expected struct
        let (parsed, consumed) = BiopMessage::parse_prefix(expected).unwrap();
        assert_eq!(consumed, expected.len());
        assert_eq!(
            parsed, expected_msg,
            "StreamMessage parse must match byte anchor struct"
        );
    }

    #[test]
    fn stream_event_message_byte_anchor() {
        // Hand-built minimal StreamEventMessage from Table 4.13:
        //
        // Offset table (from byte 0):
        //  [0..4]   magic = 0x42494F50
        //  [4]      major = 0x01
        //  [5]      minor = 0x00
        //  [6]      byte_order = 0x00
        //  [7]      message_type = 0x00
        //  [8..12]  message_size = 43
        //  [12]     objectKey_length = 1
        //  [13]     objectKey_data = 0xCD
        //  [14..18] objectKind_length = 4
        //  [18..22] objectKind_data = "ste\0"
        //  [22..24] objectInfo_length = 20 (= N6)
        //    Info_T (10 bytes, N2=0):
        //    [24]     aDescription_length = 0
        //    (no description bytes)
        //    [25..29] duration.aSeconds = 0
        //    [29..31] duration.aMicroSeconds = 0
        //    [31]     audio = 0
        //    [32]     video = 0
        //    [33]     data = 0
        //    EventList_T (10 bytes):
        //    [34..36] eventNames_count = 2
        //    [36]     name0_length = 3
        //    [37..40] "foo"
        //    [40]     name1_length = 3
        //    [41..44] "bar"
        //    (no trailing objectInfo extra; 20 - 10 - 10 = 0)
        //  [44]     serviceContextList_count = 0
        //  [45..49] messageBody_length = 6
        //    [49]     taps_count = 0
        //    [50]     eventIds_count = 2
        //    [51..53] eventId[0] = 0x0001
        //    [53..55] eventId[1] = 0x0002
        // Total = 55 bytes
        #[rustfmt::skip]
        let expected: &[u8] = &[
            // BIOP header (12 bytes)
            0x42, 0x49, 0x4F, 0x50, // magic "BIOP"
            0x01,                   // major
            0x00,                   // minor
            0x00,                   // byte_order
            0x00,                   // message_type
            0x00, 0x00, 0x00, 0x2B, // message_size = 43
            // objectKey (2 bytes)
            0x01,                   // objectKey_length = 1
            0xCD,                   // objectKey_data
            // objectKind (8 bytes)
            0x00, 0x00, 0x00, 0x04, // objectKind_length = 4
            0x73, 0x74, 0x65, 0x00, // "ste\0"
            // objectInfo_length (2 bytes) + objectInfo (20 bytes)
            0x00, 0x14,             // objectInfo_length = 20
            // Info_T (10 bytes, N2=0)
            0x00,                   // aDescription_length = 0
            0x00, 0x00, 0x00, 0x00, // duration.aSeconds = 0
            0x00, 0x00,             // duration.aMicroSeconds = 0
            0x00,                   // audio = 0
            0x00,                   // video = 0
            0x00,                   // data = 0
            // EventList_T (10 bytes): eventNames_count(2) + 2×(len(1)+name(3))
            0x00, 0x02,             // eventNames_count = 2
            0x03,                   // name0_length = 3
            0x66, 0x6F, 0x6F,       // "foo"
            0x03,                   // name1_length = 3
            0x62, 0x61, 0x72,       // "bar"
            // serviceContextList_count (1 byte)
            0x00,
            // messageBody_length (4 bytes)
            0x00, 0x00, 0x00, 0x06, // body_len = 6
            // body: taps_count(1)=0 + eventIds_count(1)=2 + eventId×2 (4)
            0x00,                   // taps_count = 0
            0x02,                   // eventIds_count = 2
            0x00, 0x01,             // eventId[0] = 1
            0x00, 0x02,             // eventId[1] = 2
        ];
        assert_eq!(expected.len(), 55);

        let expected_msg = BiopMessage::StreamEvent(StreamEventMessage {
            object_key: &[0xCD],
            stream_info: DsmStreamInfo {
                description: &[],
                duration_seconds: 0,
                duration_microseconds: 0,
                audio: 0,
                video: 0,
                data: 0,
            },
            event_names: vec![b"foo".as_ref(), b"bar".as_ref()],
            object_info_extra: &[],
            service_context: vec![],
            taps: vec![],
            event_ids: vec![1, 2],
        });

        // serialize → expected bytes
        let mut buf = vec![0u8; expected_msg.serialized_len()];
        expected_msg.serialize_into(&mut buf).unwrap();
        assert_eq!(
            buf.as_slice(),
            expected,
            "StreamEventMessage serialize must match byte anchor"
        );

        // parse expected bytes → expected struct
        let (parsed, consumed) = BiopMessage::parse_prefix(expected).unwrap();
        assert_eq!(consumed, expected.len());
        assert_eq!(
            parsed, expected_msg,
            "StreamEventMessage parse must match byte anchor struct"
        );
    }

    #[test]
    fn service_context_typed_round_trip() {
        // FileMessage with two non-trivial serviceContext entries.
        let msg = BiopMessage::File(FileMessage {
            object_key: &[0x01],
            content_size: 3,
            object_info_extra: &[],
            service_context: vec![
                ServiceContext {
                    context_id: 0xDEADBEEF,
                    data: &[1, 2, 3],
                },
                ServiceContext {
                    context_id: 0x11223344,
                    data: &[],
                },
            ],
            content: b"abc",
        });

        // serialize
        let mut buf = vec![0u8; msg.serialized_len()];
        msg.serialize_into(&mut buf).unwrap();

        // parse back
        let (parsed, consumed) = BiopMessage::parse_prefix(&buf).unwrap();
        assert_eq!(consumed, buf.len(), "consumed must equal total buf len");
        assert_eq!(parsed, msg, "parsed must equal original");

        // byte-exact re-serialize
        let mut buf2 = vec![0u8; parsed.serialized_len()];
        parsed.serialize_into(&mut buf2).unwrap();
        assert_eq!(
            buf, buf2,
            "serviceContext typed round-trip must be byte-exact"
        );

        // spot-check the wire: count byte should be 2
        // serviceContextList starts after the BIOP header + key + kind + objectInfo
        // (12 + 2 + 8 + 2 + 8 = 32 bytes in)
        assert_eq!(buf[32], 2, "serviceContextList_count must be 2");
        // first entry: context_id = 0xDEADBEEF
        assert_eq!(&buf[33..37], &[0xDE, 0xAD, 0xBE, 0xEF]);
        // first entry: context_data_length = 3
        assert_eq!(&buf[37..39], &[0x00, 0x03]);
        // first entry: context_data = [1, 2, 3]
        assert_eq!(&buf[39..42], &[0x01, 0x02, 0x03]);
        // second entry: context_id = 0x11223344
        assert_eq!(&buf[42..46], &[0x11, 0x22, 0x33, 0x44]);
        // second entry: context_data_length = 0
        assert_eq!(&buf[46..48], &[0x00, 0x00]);
    }

    #[test]
    fn binding_type_full_range_round_trip() {
        for v in 0u8..=0xFF {
            let bt = BindingType::from_u8(v);
            assert_eq!(bt.to_u8(), v, "BindingType round-trip failed for 0x{v:02X}");
        }
    }

    #[test]
    fn binding_type_known_values() {
        assert_eq!(BindingType::from_u8(0x01), BindingType::NObject);
        assert_eq!(BindingType::from_u8(0x02), BindingType::NContext);
        assert_eq!(BindingType::NObject.name(), "nobject");
        assert_eq!(BindingType::NContext.name(), "ncontext");
        assert_eq!(BindingType::Reserved(0x05).name(), "reserved");
    }

    #[test]
    fn directory_message_binding_type_round_trip() {
        let msg = sample_dir_message();
        let mut buf = vec![0u8; msg.serialized_len()];
        msg.serialize_into(&mut buf).unwrap();
        let (parsed, _) = BiopMessage::parse_prefix(&buf).unwrap();
        match parsed {
            BiopMessage::Directory(d) => {
                assert_eq!(d.bindings[0].binding_type, BindingType::NObject);
            }
            other => panic!("expected Directory, got {other:?}"),
        }
    }

    // ── 32-bit wire-length overflow guards ───────────────────────────────────
    //
    // `messageBody_length` (and FileMessage's `content_length`, and the BIOP
    // header's `message_size`) are 32-bit wire fields added to a cursor
    // position. On a 32-bit target, `cur + 0xFFFF_FFFF` can wrap `usize`
    // rather than exceed it, defeating the `> end` bounds check. These tests
    // pin the "returns Err, never panics" contract for every such site; on
    // this (64-bit) host the addition cannot itself wrap, so the assertions
    // already held pre-fix too (see the crate CLAUDE.md note on 32-bit-only
    // panics) — they guard the fixed `super::span` helper against regressing
    // back to unchecked arithmetic.

    #[test]
    fn directory_message_oversized_body_length_errors() {
        let msg = BiopMessage::Directory(DirectoryMessage {
            object_kind: *b"dir\0",
            object_key: &[0x01],
            object_info: &[],
            service_context: vec![],
            bindings: vec![],
        });
        let mut buf = vec![0u8; msg.serialized_len()];
        msg.serialize_into(&mut buf).unwrap();

        // messageBody_length offset = BIOP header(12) + objectKey_length(1)
        // + objectKey_data(1, key=[0x01]) + objectKind_length(4)
        // + objectKind_data(4) + objectInfo_length(2) + objectInfo_data(0)
        // + serviceContextList_count(1) + entries(0).
        let off = 12 + 1 + 1 + 4 + 4 + 2 + 1;
        assert_eq!(
            u32::from_be_bytes(buf[off..off + 4].try_into().unwrap()),
            BINDINGS_COUNT_FIELD as u32,
            "sanity: with zero bindings, messageBody_length must equal bindings_count field size"
        );
        buf[off..off + 4].copy_from_slice(&0xFFFF_FFFFu32.to_be_bytes());
        assert_eq!(
            BiopMessage::parse_prefix(&buf).err(),
            Some(crate::error::Error::SectionLengthOverflow {
                declared: 4294967295,
                available: 2
            }),
            "messageBody_length=0xFFFFFFFF must return Err, not panic"
        );
    }

    #[test]
    fn file_message_oversized_body_length_errors() {
        let content: &[u8] = b"Hello, BIOP!";
        let msg = sample_file_message(&[0x01], content);
        let mut buf = vec![0u8; msg.serialized_len()];
        msg.serialize_into(&mut buf).unwrap();

        // messageBody_length offset = BIOP header(12) + objectKey_length(1)
        // + objectKey_data(1) + objectKind_length(4) + objectKind_data(4)
        // + objectInfo_length(2) + objectInfo_data(FILE_CONTENT_SIZE_LEN=8)
        // + serviceContextList_count(1) + entries(0).
        let off = 12 + 1 + 1 + 4 + 4 + 2 + 8 + 1;
        let expected_body_len = (FILE_CONTENT_LEN_FIELD + content.len()) as u32;
        assert_eq!(
            u32::from_be_bytes(buf[off..off + 4].try_into().unwrap()),
            expected_body_len,
            "sanity: computed messageBody_length offset must match the wire value"
        );
        buf[off..off + 4].copy_from_slice(&0xFFFF_FFFFu32.to_be_bytes());
        assert_eq!(
            BiopMessage::parse_prefix(&buf).err(),
            Some(crate::error::Error::SectionLengthOverflow {
                declared: 4294967295,
                available: 16
            }),
            "messageBody_length=0xFFFFFFFF must return Err, not panic"
        );
    }

    #[test]
    fn file_message_oversized_content_length_errors() {
        let content: &[u8] = b"Hello, BIOP!";
        let msg = sample_file_message(&[0x01], content);
        let mut buf = vec![0u8; msg.serialized_len()];
        msg.serialize_into(&mut buf).unwrap();

        // content_length immediately follows messageBody_length (both 4 bytes).
        let body_len_off = 12 + 1 + 1 + 4 + 4 + 2 + 8 + 1;
        let off = body_len_off + MESSAGE_BODY_LEN_FIELD;
        assert_eq!(
            u32::from_be_bytes(buf[off..off + 4].try_into().unwrap()),
            content.len() as u32,
            "sanity: computed content_length offset must match the wire value"
        );
        buf[off..off + 4].copy_from_slice(&0xFFFF_FFFFu32.to_be_bytes());
        assert_eq!(
            BiopMessage::parse_prefix(&buf).err(),
            Some(crate::error::Error::SectionLengthOverflow {
                declared: 4294967295,
                available: 12
            }),
            "content_length=0xFFFFFFFF must return Err, not panic"
        );
    }

    #[test]
    fn stream_message_oversized_body_length_errors() {
        use crate::carousel::biop::ior::Tap;
        let msg = BiopMessage::Stream(StreamMessage {
            object_key: &[0xAB],
            stream_info: DsmStreamInfo {
                description: b"vid",
                duration_seconds: 0,
                duration_microseconds: 0,
                audio: 1,
                video: 1,
                data: 0,
            },
            object_info_extra: &[],
            service_context: vec![],
            taps: vec![Tap {
                id: 0,
                use_: 0x0018,
                association_tag: 0x0047,
                selector: &[],
            }],
        });
        let mut buf = vec![0u8; msg.serialized_len()];
        msg.serialize_into(&mut buf).unwrap();

        // Same layout as `stream_message_byte_anchor`: messageBody_length at [38..42].
        let off = 38;
        assert_eq!(
            &buf[off..off + 4],
            &[0x00, 0x00, 0x00, 0x08],
            "sanity: messageBody_length offset must match the byte anchor"
        );
        buf[off..off + 4].copy_from_slice(&0xFFFF_FFFFu32.to_be_bytes());
        assert_eq!(
            BiopMessage::parse_prefix(&buf).err(),
            Some(crate::error::Error::SectionLengthOverflow {
                declared: 4294967295,
                available: 8
            }),
            "messageBody_length=0xFFFFFFFF must return Err, not panic"
        );
    }

    #[test]
    fn stream_event_message_oversized_body_length_errors() {
        let msg = BiopMessage::StreamEvent(StreamEventMessage {
            object_key: &[0xCD],
            stream_info: DsmStreamInfo {
                description: &[],
                duration_seconds: 0,
                duration_microseconds: 0,
                audio: 0,
                video: 0,
                data: 0,
            },
            event_names: vec![b"foo".as_ref(), b"bar".as_ref()],
            object_info_extra: &[],
            service_context: vec![],
            taps: vec![],
            event_ids: vec![1, 2],
        });
        let mut buf = vec![0u8; msg.serialized_len()];
        msg.serialize_into(&mut buf).unwrap();

        // Same layout as `stream_event_message_byte_anchor`: messageBody_length at [45..49].
        let off = 45;
        assert_eq!(
            &buf[off..off + 4],
            &[0x00, 0x00, 0x00, 0x06],
            "sanity: messageBody_length offset must match the byte anchor"
        );
        buf[off..off + 4].copy_from_slice(&0xFFFF_FFFFu32.to_be_bytes());
        assert_eq!(
            BiopMessage::parse_prefix(&buf).err(),
            Some(crate::error::Error::SectionLengthOverflow {
                declared: 4294967295,
                available: 6
            }),
            "messageBody_length=0xFFFFFFFF must return Err, not panic"
        );
    }

    #[test]
    fn biop_header_oversized_message_size_errors() {
        let content: &[u8] = b"Hello, BIOP!";
        let msg = sample_file_message(&[0x01], content);
        let mut buf = vec![0u8; msg.serialized_len()];
        msg.serialize_into(&mut buf).unwrap();

        // message_size is the BIOP header's own 32-bit length (bytes [8..12]).
        buf[8..12].copy_from_slice(&0xFFFF_FFFFu32.to_be_bytes());
        assert_eq!(
            BiopMessage::parse_prefix(&buf).err(),
            Some(crate::error::Error::SectionLengthOverflow {
                declared: 4294967295,
                available: 41
            }),
            "message_size=0xFFFFFFFF must return Err, not panic"
        );
    }

    #[cfg(feature = "flate2")]
    #[test]
    fn decompress_zlib_bounded_rejects_oversized_output() {
        use flate2::{Compression, write::ZlibEncoder};
        use std::io::Write;

        // ~1 MiB of zeros compresses to a tiny stream but inflates far past a
        // small cap; the bounded reader must stop and error rather than
        // allocate the full output.
        let original = vec![0u8; 1024 * 1024];
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&original).unwrap();
        let compressed = encoder.finish().unwrap();

        let result = decompress_zlib_bounded(&compressed, Limit::new("test module", 1024));
        assert_eq!(
            result.err(),
            Some(crate::error::Error::TooLarge {
                limit_name: "test module",
                limit_bytes: 1024
            }),
            "decompressed output exceeding the limit must return Err"
        );
    }
}
