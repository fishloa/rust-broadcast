//! Data Broadcast Id Descriptor — ETSI EN 300 468 V1.20.1 §6.2.12 (tag 0x66).
//!
//! Table 32 (PDF p. 72). Identifies the data broadcast specification used by a
//! data component, plus an `id_selector_byte` tail whose interpretation depends
//! on the `data_broadcast_id` (see ETSI TS 101 162).
//!
//! [`DataBroadcastIdDescriptor::typed_selector`] reads it as an [`IdSelector`]:
//!
//! - 0x000A (software update): [`SsuIdSelector`], TS 102 006 §7.1 Table 4;
//! - 0x000B (IP/MAC notification): [`IpMacNotificationInfo`], EN 301 192
//!   §8.3.1 Table 12;
//! - 0x00F0, 0x00F1 (DVB/MHP object carousel, MHP multiprotocol
//!   encapsulation): the application types of TS 102 809 §5.3.5.2.2 Table 19.
//!
//! No standard gives the other ids a selector here: EN 301 192 defines those
//! of 0x0005..=0x0007 and 0x0009 for the `data_broadcast_descriptor` only
//! (TR 101 202 §4.6.7.2), and TS 102 796 V1.7.1 §7.2.3.1 leaves the bytes of
//! 0x0123 (HbbTV) undefined. Those bytes are [`IdSelector::Raw`].
//!
//! Build the descriptor from a typed selector and read it back:
//!
//! ```
//! use broadcast_core::{Parse, Serialize};
//! use dvb_si::descriptors::data_broadcast_id::{
//!     AutostartApplicationType, DATA_BROADCAST_ID_MHP_OBJECT_CAROUSEL,
//!     DataBroadcastIdDescriptor, IdSelector,
//! };
//! use dvb_si::tables::ait::ApplicationType;
//!
//! let selector = IdSelector::ApplicationTypes(vec![AutostartApplicationType::new(
//!     ApplicationType::HbbTv,
//! )]);
//! let mut storage = Vec::new();
//! let d = DataBroadcastIdDescriptor::with_selector(
//!     DATA_BROADCAST_ID_MHP_OBJECT_CAROUSEL,
//!     &selector,
//!     &mut storage,
//! )
//! .unwrap();
//! let bytes = d.try_to_bytes().unwrap();
//! assert_eq!(bytes, [0x66, 4, 0x00, 0xF0, 0x80, 0x10]);
//! assert_eq!(DataBroadcastIdDescriptor::parse(&bytes).unwrap().typed_selector(), selector);
//! ```

mod selector;

pub use selector::{
    AutostartApplicationType, INT_VERSION_RESERVED_BITS, IntSubTable, IpMacNotificationInfo,
};

use super::descriptor_body;
use crate::error::{Error, Result};
use alloc::vec::Vec;
use broadcast_core::len::need_out;
use broadcast_core::reserved::ReservedOnes;
use broadcast_core::{Parse, Serialize};

/// SSU `update_type` — ETSI TS 102 006 §7.1 Table 5
/// (`private/specs-verified/dvb/dvb-si/`, Table 5 — Update_type coding).
///
/// 4-bit field in each OUI entry of the SSU `id_selector`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum UpdateType {
    /// `0x0` — proprietary update solution.
    ProprietaryUpdateSolution,
    /// `0x1` — standard update carousel (i.e. without notification table) via broadcast.
    StandardUpdateCarousel,
    /// `0x2` — system software update carousel with notification table (UNT) both available via broadcast.
    UntCarousel,
    /// `0x3` — system software update signalled via broadcast UNT, update available from the return channel.
    UntReturnChannel,
    /// `0x4` — system software update signalled via broadcast UNT, update available from the Internet.
    UntInternet,
    /// `0x5`–`0xF` — reserved for future use.
    Reserved(u8),
}

impl UpdateType {
    #[must_use]
    /// Creates a value from a 4-bit wire nibble, preserving every possible
    /// value for lossless round-trip.
    pub fn from_u8(v: u8) -> Self {
        match v & SSU_UPDATE_TYPE_MASK {
            0x0 => Self::ProprietaryUpdateSolution,
            0x1 => Self::StandardUpdateCarousel,
            0x2 => Self::UntCarousel,
            0x3 => Self::UntReturnChannel,
            0x4 => Self::UntInternet,
            v => Self::Reserved(v),
        }
    }

    #[must_use]
    /// Returns the 4-bit wire nibble for this value.
    pub const fn to_u8(self) -> u8 {
        match self {
            Self::ProprietaryUpdateSolution => 0x0,
            Self::StandardUpdateCarousel => 0x1,
            Self::UntCarousel => 0x2,
            Self::UntReturnChannel => 0x3,
            Self::UntInternet => 0x4,
            Self::Reserved(v) => v,
        }
    }

    #[must_use]
    /// Returns the spec token for this value.
    pub fn name(self) -> &'static str {
        match self {
            Self::ProprietaryUpdateSolution => "proprietary update solution",
            Self::StandardUpdateCarousel => "standard update carousel",
            Self::UntCarousel => "SSU carousel with UNT",
            Self::UntReturnChannel => "SSU UNT (return channel)",
            Self::UntInternet => "SSU UNT (Internet)",
            Self::Reserved(_) => "reserved",
        }
    }
}
broadcast_core::impl_spec_display!(UpdateType, Reserved);

/// Descriptor tag for data_broadcast_id_descriptor.
pub const TAG: u8 = 0x66;
const HEADER_LEN: usize = 2;
/// Fixed prefix length: the 16-bit data_broadcast_id (EN 300 468 Table 32).
const ID_LEN: usize = 2;

/// `data_broadcast_id` of multiprotocol encapsulation (EN 301 192 §7.2.1).
pub const DATA_BROADCAST_ID_MPE: u16 = 0x0005;
/// `data_broadcast_id` of a DVB data carousel (EN 301 192 §10.3.1).
pub const DATA_BROADCAST_ID_DATA_CAROUSEL: u16 = 0x0006;
/// `data_broadcast_id` of a DVB object carousel (EN 301 192 §11.3.2).
pub const DATA_BROADCAST_ID_OBJECT_CAROUSEL: u16 = 0x0007;
/// `data_broadcast_id` of a higher protocol on asynchronous data streams
/// (EN 301 192 §12.2.1).
pub const DATA_BROADCAST_ID_HIGHER_PROTOCOL: u16 = 0x0009;
/// `data_broadcast_id` value for DVB System Software Update (TS 102 006).
pub const DATA_BROADCAST_ID_SSU: u16 = 0x000A;
/// `data_broadcast_id` of an IP/MAC Notification Table (EN 301 192 §8.3.1).
pub const DATA_BROADCAST_ID_INT: u16 = 0x000B;
/// `data_broadcast_id` of a DVB/MHP object carousel (TS 102 809 Table 38).
pub const DATA_BROADCAST_ID_MHP_OBJECT_CAROUSEL: u16 = 0x00F0;
/// `data_broadcast_id` of MHP multiprotocol encapsulation (TS 102 727
/// Table 90; reserved in TS 102 809 Table 38).
pub const DATA_BROADCAST_ID_MHP_MPE: u16 = 0x00F1;
/// `data_broadcast_id` of an application announcement (TS 102 809 Table 38).
pub const DATA_BROADCAST_ID_APPLICATION_PRESENCE: u16 = 0x00F2;
/// `data_broadcast_id` of HbbTV (TS 102 796 §7.2.3.1 and §7.2.6).
pub const DATA_BROADCAST_ID_HBBTV: u16 = 0x0123;

// SSU id_selector constants (TS 102 006 Table 4).
/// OUI_data_length field: 1 byte.
const SSU_OUI_DATA_LENGTH_LEN: usize = 1;
/// Per-OUI fixed fields: OUI(3) + combined-byte-1(1) + combined-byte-2(1) +
/// selector_length(1) = 6 bytes before the selector bytes.
const SSU_OUI_FIXED_LEN: usize = 6;
/// Width of an OUI, bytes.
pub const OUI_LEN: usize = 3;
/// Offset of the `reserved`/`update_type` byte in an OUI entry.
const SSU_UPDATE_TYPE_OFFSET: usize = OUI_LEN;
/// Offset of the `reserved`/`uvf`/`update_version` byte in an OUI entry.
const SSU_UPDATE_VERSION_OFFSET: usize = SSU_UPDATE_TYPE_OFFSET + 1;
/// Offset of `selector_length` in an OUI entry.
const SSU_SELECTOR_LENGTH_OFFSET: usize = SSU_UPDATE_VERSION_OFFSET + 1;
/// Shift of `reserved_4` in its OUI-entry byte.
const SSU_RESERVED_UPDATE_TYPE_SHIFT: u8 = 4;
/// Shift of `reserved_2` in its OUI-entry byte.
const SSU_RESERVED_UPDATE_VERSION_SHIFT: u8 = 6;
const SSU_UPDATE_TYPE_MASK: u8 = 0x0F;
/// Default of the 4-bit `reserved` ahead of `update_type` (TS 102 006 Table 4,
/// V1.2.1-V1.4.1): `1111`. **UNVERIFIED value**: no edition of TS 102 006
/// states a value for the selector's `reserved` rows (audit §2/§5), so the
/// current emitted default (all ones, the H.222.0/DVB convention) is kept;
/// the one real capture with an SSU selector (TSDuck `test-002.ts`) writes
/// zeros. Parse preserves whatever is read.
pub const SSU_RESERVED_4_DEFAULT: ReservedOnes<SSU_RESERVED_UPDATE_TYPE_BITS> =
    ReservedOnes::<SSU_RESERVED_UPDATE_TYPE_BITS>::FILL;
/// Width of the 4-bit `reserved` in an OUI entry.
pub const SSU_RESERVED_UPDATE_TYPE_BITS: u32 = 4;
/// Width of the 2-bit `reserved` in an OUI entry.
pub const SSU_RESERVED_UPDATE_VERSION_BITS: u32 = 2;
/// Default of the 2-bit `reserved` ahead of `update_versioning_flag` (same
/// provenance and caveat as [`SSU_RESERVED_4_DEFAULT`]): `11`.
pub const SSU_RESERVED_2_DEFAULT: ReservedOnes<SSU_RESERVED_UPDATE_VERSION_BITS> =
    ReservedOnes::<SSU_RESERVED_UPDATE_VERSION_BITS>::FILL;
const SSU_UPDATE_VERSIONING_FLAG_MASK: u8 = 0x20;
const SSU_UPDATE_VERSION_MASK: u8 = 0x1F;

/// Returns the well-known name for a `data_broadcast_id`, or `None` if the
/// ID is not recognised.
///
/// Verified entries from the DVB Services registry.
#[must_use]
pub fn data_broadcast_id_name(id: u16) -> Option<&'static str> {
    match id {
        0x0005 => Some("Multiprotocol Encapsulation (MPE)"),
        0x0006 => Some("Data Carousel"),
        0x0007 => Some("Object Carousel"),
        DATA_BROADCAST_ID_SSU => Some("System Software Update (SSU)"),
        0x000B => Some("IP/MAC Notification (INT)"),
        0x00F0 => Some("MHP Object Carousel"),
        0x0123 => Some("HbbTV"),
        _ => None,
    }
}

/// One OUI entry in an SSU `id_selector` — TS 102 006 §7.1 Table 4.
///
/// Wire layout per entry (all in bits):
///
/// ```text
/// OUI                       24  bslbf
/// reserved                   4  bslbf
/// update_type                4  uimsbf  (Table 5)
/// reserved                   2  bslbf
/// update_versioning_flag     1  uimsbf
/// update_version             5  uimsbf
/// selector_length            8  uimsbf
/// selector_byte × N          8  uimsbf
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SsuOuiEntry<'a> {
    /// `OUI` — 24-bit IEEE Organizationally Unique Identifier.
    pub oui: [u8; OUI_LEN],
    /// `update_type` `[3:0]` — TS 102 006 Table 5 coding.
    pub update_type: UpdateType,
    /// `update_versioning_flag` — when `1`, `update_version` is valid.
    pub update_versioning_flag: bool,
    /// `update_version` `[4:0]` — version counter; only meaningful when
    /// `update_versioning_flag` is set.
    pub update_version: u8,
    /// `selector_byte` loop — additional targeting selector bytes.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub selector: &'a [u8],
    /// `reserved(4)` ahead of `update_type` (4 bits, right-aligned). Captured
    /// on parse, re-emitted verbatim; [`SsuOuiEntry::new`] uses
    /// [`SSU_RESERVED_4_DEFAULT`] (value unverified, see there).
    pub reserved_4: ReservedOnes<SSU_RESERVED_UPDATE_TYPE_BITS>,
    /// `reserved(2)` ahead of `update_versioning_flag` (2 bits, right-aligned).
    /// Captured on parse, re-emitted verbatim; [`SsuOuiEntry::new`] uses
    /// [`SSU_RESERVED_2_DEFAULT`] (value unverified, see there).
    pub reserved_2: ReservedOnes<SSU_RESERVED_UPDATE_VERSION_BITS>,
}

impl<'a> SsuOuiEntry<'a> {
    /// Build with the spec-default (current-convention) reserved bits.
    #[must_use]
    pub const fn new(
        oui: [u8; 3],
        update_type: UpdateType,
        update_versioning_flag: bool,
        update_version: u8,
        selector: &'a [u8],
    ) -> Self {
        Self {
            oui,
            update_type,
            update_versioning_flag,
            update_version,
            selector,
            reserved_4: SSU_RESERVED_4_DEFAULT,
            reserved_2: SSU_RESERVED_2_DEFAULT,
        }
    }
}

/// Typed `id_selector` for `data_broadcast_id = 0x000A` (SSU) —
/// TS 102 006 §7.1 Table 4 `system_software_update_info()`.
///
/// Wire layout:
///
/// ```text
/// system_software_update_info() {
///   OUI_data_length  8  uimsbf   (byte count of the OUI loop)
///   for (i=0; i<N; i++) {
///     OUI                       24
///     reserved | update_type     8  (upper 4 = reserved, lower 4 = update_type)
///     reserved | uvf | uversion  8  (upper 2 = reserved, bit5 = uvf, lower 5 = uversion)
///     selector_length            8
///     selector_byte × M          8
///   }
///   private_data_byte × P  8   (remainder after OUI loop)
/// }
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SsuIdSelector<'a> {
    /// OUI entries (the `OUI_data_length`-bounded loop).
    pub oui_entries: Vec<SsuOuiEntry<'a>>,
    /// `private_data_byte` tail — bytes after the OUI loop.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub private_data: &'a [u8],
}

/// The `id_selector` typed by `data_broadcast_id`.
///
/// [`Self::read`] returns every variant. The deprecated [`Self::parse`] keeps
/// its 17.4 behaviour: only `Ssu` and `Raw`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum IdSelector<'a> {
    /// `data_broadcast_id = 0x000A` — TS 102 006 §7.1 Table 4 SSU selector.
    Ssu(SsuIdSelector<'a>),
    /// The bytes of an id for which no selector is defined; empty when the
    /// descriptor carries none.
    #[cfg_attr(feature = "serde", serde(borrow))]
    Raw(&'a [u8]),
    /// `data_broadcast_id = 0x000B` — EN 301 192 §8.3.1 Table 12.
    IpMacNotification(IpMacNotificationInfo<'a>),
    /// `data_broadcast_id = 0x00F0` or `0x00F1` — TS 102 809 §5.3.5.2.2
    /// Table 19. An empty list says nothing about the types carried.
    ApplicationTypes(Vec<AutostartApplicationType>),
    /// The bytes of an id whose layout is known, but which do not follow it.
    /// They are kept and serialize unchanged.
    Unparsed {
        /// The selector as carried.
        bytes: &'a [u8],
        /// Why it is not typed.
        #[cfg_attr(
            feature = "serde",
            serde(serialize_with = "crate::descriptors::serialize_display")
        )]
        error: Error,
    },
}

impl<'a> IdSelector<'a> {
    /// Read `bytes` as the selector of `data_broadcast_id`. Never fails: see
    /// [`Self::Raw`] and [`Self::Unparsed`]. A structured selector that is
    /// absent (no bytes) is an empty [`Self::Raw`].
    #[must_use]
    pub fn read(data_broadcast_id: u16, bytes: &'a [u8]) -> Self {
        let typed = match data_broadcast_id {
            DATA_BROADCAST_ID_SSU | DATA_BROADCAST_ID_INT if bytes.is_empty() => {
                Ok(Self::Raw(bytes))
            }
            DATA_BROADCAST_ID_SSU => SsuIdSelector::parse(bytes).map(Self::Ssu),
            DATA_BROADCAST_ID_INT => {
                IpMacNotificationInfo::parse(bytes).map(Self::IpMacNotification)
            }
            DATA_BROADCAST_ID_MHP_OBJECT_CAROUSEL | DATA_BROADCAST_ID_MHP_MPE => {
                AutostartApplicationType::read_all(bytes).map(Self::ApplicationTypes)
            }
            _ => Ok(Self::Raw(bytes)),
        };
        typed.unwrap_or_else(|error| Self::Unparsed { bytes, error })
    }

    /// Parse bytes as [`Self::Ssu`] for `0x000A` and [`Self::Raw`] for every
    /// other id.
    #[deprecated(
        since = "17.5.0",
        note = "use `IdSelector::read`, which types every defined selector; removed in the next breaking version (#5270)"
    )]
    pub fn parse(data_broadcast_id: u16, bytes: &'a [u8]) -> Result<Self> {
        Self::ssu_or_raw(data_broadcast_id, bytes)
    }

    fn ssu_or_raw(data_broadcast_id: u16, bytes: &'a [u8]) -> Result<Self> {
        if data_broadcast_id == DATA_BROADCAST_ID_SSU {
            Ok(IdSelector::Ssu(SsuIdSelector::parse(bytes)?))
        } else {
            Ok(IdSelector::Raw(bytes))
        }
    }

    /// Serialized byte length of this selector (not including the surrounding
    /// descriptor tag/length or the 16-bit data_broadcast_id field).
    pub fn serialized_len(&self) -> usize {
        match self {
            IdSelector::Ssu(s) => s.serialized_len(),
            IdSelector::IpMacNotification(i) => i.serialized_len(),
            IdSelector::ApplicationTypes(types) => types.len() * AutostartApplicationType::LEN,
            IdSelector::Raw(b) | IdSelector::Unparsed { bytes: b, .. } => b.len(),
        }
    }
}

impl Serialize for IdSelector<'_> {
    type Error = crate::error::Error;

    fn serialized_len(&self) -> usize {
        self.serialized_len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        match self {
            IdSelector::Ssu(s) => s.serialize_into(buf),
            IdSelector::IpMacNotification(i) => i.serialize_into(buf),
            IdSelector::ApplicationTypes(types) => AutostartApplicationType::write_all(types, buf),
            IdSelector::Raw(b) | IdSelector::Unparsed { bytes: b, .. } => {
                need_out(buf, b.len(), "IdSelector")?;
                buf[..b.len()].copy_from_slice(b);
                Ok(b.len())
            }
        }
    }
}

impl<'a> Parse<'a> for SsuIdSelector<'a> {
    type Error = crate::error::Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        if bytes.len() < SSU_OUI_DATA_LENGTH_LEN {
            return Err(Error::InvalidDescriptor {
                tag: TAG,
                reason: "SSU id_selector too short for OUI_data_length",
            });
        }
        let oui_data_length = bytes[0] as usize;
        let oui_loop_end = SSU_OUI_DATA_LENGTH_LEN + oui_data_length;
        if oui_loop_end > bytes.len() {
            return Err(Error::InvalidDescriptor {
                tag: TAG,
                reason: "SSU id_selector OUI_data_length exceeds available bytes",
            });
        }
        let mut pos = SSU_OUI_DATA_LENGTH_LEN;
        let mut oui_entries = Vec::new();
        while pos < oui_loop_end {
            if pos + SSU_OUI_FIXED_LEN > oui_loop_end {
                return Err(Error::InvalidDescriptor {
                    tag: TAG,
                    reason: "SSU id_selector OUI entry truncated",
                });
            }
            let mut oui = [0u8; OUI_LEN];
            oui.copy_from_slice(&bytes[pos..pos + OUI_LEN]);
            let byte3 = bytes[pos + SSU_UPDATE_TYPE_OFFSET]; // reserved(4)|update_type(4)
            let byte4 = bytes[pos + SSU_UPDATE_VERSION_OFFSET]; // reserved(2)|uvf(1)|uversion(5)
            let selector_length = bytes[pos + SSU_SELECTOR_LENGTH_OFFSET] as usize;
            pos += SSU_OUI_FIXED_LEN;
            if pos + selector_length > oui_loop_end {
                return Err(Error::InvalidDescriptor {
                    tag: TAG,
                    reason: "SSU id_selector OUI selector_length exceeds OUI loop",
                });
            }
            let selector = &bytes[pos..pos + selector_length];
            pos += selector_length;
            oui_entries.push(SsuOuiEntry {
                oui,
                update_type: UpdateType::from_u8(byte3 & SSU_UPDATE_TYPE_MASK),
                update_versioning_flag: (byte4 & SSU_UPDATE_VERSIONING_FLAG_MASK) != 0,
                update_version: byte4 & SSU_UPDATE_VERSION_MASK,
                selector,
                reserved_4: ReservedOnes::from_bits(u64::from(
                    byte3 >> SSU_RESERVED_UPDATE_TYPE_SHIFT,
                )),
                reserved_2: ReservedOnes::from_bits(u64::from(
                    byte4 >> SSU_RESERVED_UPDATE_VERSION_SHIFT,
                )),
            });
        }
        let private_data = &bytes[oui_loop_end..];
        Ok(SsuIdSelector {
            oui_entries,
            private_data,
        })
    }
}

impl Serialize for SsuIdSelector<'_> {
    type Error = crate::error::Error;

    fn serialized_len(&self) -> usize {
        let oui_body: usize = self
            .oui_entries
            .iter()
            .map(|e| SSU_OUI_FIXED_LEN + e.selector.len())
            .sum();
        SSU_OUI_DATA_LENGTH_LEN + oui_body + self.private_data.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "SsuIdSelector")?;
        let oui_body: usize = self
            .oui_entries
            .iter()
            .map(|e| SSU_OUI_FIXED_LEN + e.selector.len())
            .sum();
        buf[0] = broadcast_core::len::fit_u8(oui_body, "OUI_data_length")?;
        let mut pos = SSU_OUI_DATA_LENGTH_LEN;
        for e in &self.oui_entries {
            buf[pos..pos + OUI_LEN].copy_from_slice(&e.oui);
            buf[pos + SSU_UPDATE_TYPE_OFFSET] = ((e.reserved_4.get() as u8)
                << SSU_RESERVED_UPDATE_TYPE_SHIFT)
                | broadcast_core::len::fit_mask(
                    e.update_type.to_u8(),
                    SSU_UPDATE_TYPE_MASK,
                    "update_type",
                )?;
            let uvf_bit: u8 = if e.update_versioning_flag {
                SSU_UPDATE_VERSIONING_FLAG_MASK
            } else {
                0
            };
            buf[pos + SSU_UPDATE_VERSION_OFFSET] = ((e.reserved_2.get() as u8)
                << SSU_RESERVED_UPDATE_VERSION_SHIFT)
                | uvf_bit
                | broadcast_core::len::fit_mask(
                    e.update_version,
                    SSU_UPDATE_VERSION_MASK,
                    "update_version",
                )?;
            buf[pos + SSU_SELECTOR_LENGTH_OFFSET] =
                broadcast_core::len::fit_u8(e.selector.len(), "selector_length")?;
            pos += SSU_OUI_FIXED_LEN;
            buf[pos..pos + e.selector.len()].copy_from_slice(e.selector);
            pos += e.selector.len();
        }
        buf[pos..pos + self.private_data.len()].copy_from_slice(self.private_data);
        Ok(len)
    }
}

/// Fields of the JSON form of [`DataBroadcastIdDescriptor`].
#[cfg(feature = "serde")]
const JSON_FIELDS: usize = 3;

/// Data Broadcast Id Descriptor (tag 0x66).
///
/// The JSON form carries the `id_selector` bytes and, for the ids whose
/// selector a standard defines, [`Self::typed_selector`] beside them.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "yoke", derive(yoke::Yokeable))]
pub struct DataBroadcastIdDescriptor<'a> {
    /// 16-bit data_broadcast_id (ETSI TS 101 162 registration).
    pub data_broadcast_id: u16,
    /// The `id_selector_byte` run (wire bytes, unchanged on round-trip).
    ///
    /// **Deprecated:** read it through [`Self::typed_selector`]
    /// ([`IdSelector::Raw`] and [`IdSelector::Unparsed`] carry the bytes that
    /// have no typed form) and build with [`Self::with_selector`]. The field is
    /// removed in the next breaking version (#5270).
    #[deprecated(
        since = "17.5.0",
        note = "read through `typed_selector`, build with `with_selector`; the field is removed in the next breaking version (#5270)"
    )]
    pub id_selector: &'a [u8],
}

impl<'a> DataBroadcastIdDescriptor<'a> {
    #[expect(deprecated)]
    const fn assemble(data_broadcast_id: u16, id_selector: &'a [u8]) -> Self {
        Self {
            data_broadcast_id,
            id_selector,
        }
    }

    #[expect(deprecated)]
    const fn selector_bytes(&self) -> &'a [u8] {
        self.id_selector
    }

    /// Build a descriptor that carries `selector`, whose wire form is written
    /// to `storage` (cleared first) and borrowed from it.
    ///
    /// # Errors
    /// Those of serializing `selector`.
    pub fn with_selector(
        data_broadcast_id: u16,
        selector: &IdSelector<'_>,
        storage: &'a mut Vec<u8>,
    ) -> Result<Self> {
        storage.clear();
        selector.serialize_append(storage)?;
        Ok(Self::assemble(data_broadcast_id, storage))
    }

    /// The `id_selector` typed by `data_broadcast_id`. Bytes that do not
    /// follow their layout are [`IdSelector::Unparsed`] and never fail the
    /// descriptor.
    #[must_use]
    pub fn typed_selector(&self) -> IdSelector<'a> {
        IdSelector::read(self.data_broadcast_id, self.selector_bytes())
    }

    /// Decode the `id_selector` tail: [`IdSelector::Ssu`] for `0x000A`
    /// (TS 102 006 §7.1 Table 4), [`IdSelector::Raw`] for every other id.
    #[deprecated(
        since = "17.5.0",
        note = "use `typed_selector`, which types every defined selector and never fails; removed in the next breaking version (#5270)"
    )]
    pub fn id_selector_decoded(&self) -> Result<IdSelector<'a>> {
        IdSelector::ssu_or_raw(self.data_broadcast_id, self.selector_bytes())
    }
}

#[cfg(feature = "serde")]
impl serde::Serialize for DataBroadcastIdDescriptor<'_> {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> core::result::Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut st = serializer.serialize_struct("DataBroadcastIdDescriptor", JSON_FIELDS)?;
        st.serialize_field("data_broadcast_id", &self.data_broadcast_id)?;
        st.serialize_field("id_selector", &self.selector_bytes())?;
        match self.typed_selector() {
            IdSelector::Raw(_) => st.skip_field("typed_selector")?,
            typed => st.serialize_field("typed_selector", &typed)?,
        }
        st.end()
    }
}

impl<'a> Parse<'a> for DataBroadcastIdDescriptor<'a> {
    type Error = crate::error::Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = descriptor_body(
            bytes,
            TAG,
            "DataBroadcastIdDescriptor",
            "unexpected tag for data_broadcast_id_descriptor",
        )?;
        let (id_bytes, id_selector) =
            body.split_first_chunk::<ID_LEN>()
                .ok_or(Error::InvalidDescriptor {
                    tag: TAG,
                    reason: "data_broadcast_id_descriptor body shorter than 2 bytes",
                })?;
        let data_broadcast_id = u16::from_be_bytes(*id_bytes);
        Ok(Self::assemble(data_broadcast_id, id_selector))
    }
}

impl Serialize for DataBroadcastIdDescriptor<'_> {
    type Error = crate::error::Error;
    fn serialized_len(&self) -> usize {
        HEADER_LEN + ID_LEN + self.selector_bytes().len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        let body = ID_LEN + self.selector_bytes().len();
        if body > u8::MAX as usize {
            return Err(Error::InvalidDescriptor {
                tag: TAG,
                reason: "data_broadcast_id_descriptor body exceeds 255 bytes",
            });
        }
        need_out(buf, len, "DataBroadcastIdDescriptor")?;
        crate::descriptors::write_descriptor_header(buf, TAG, body)?;
        buf[HEADER_LEN..HEADER_LEN + ID_LEN].copy_from_slice(&self.data_broadcast_id.to_be_bytes());
        buf[HEADER_LEN + ID_LEN..len].copy_from_slice(self.selector_bytes());
        Ok(len)
    }
}
impl<'a> crate::traits::DescriptorDef<'a> for DataBroadcastIdDescriptor<'a> {
    const TAG: u8 = TAG;
    const NAME: &'static str = "DATA_BROADCAST_ID";
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    // ── DataBroadcastIdDescriptor (non-SSU raw path) ──────────────────────────

    #[test]
    fn parse_extracts_id_and_raw_selector() {
        let bytes = [TAG, 0x05, 0x00, 0x0C, 0xAA, 0xBB, 0xCC];
        let d = DataBroadcastIdDescriptor::parse(&bytes).unwrap();
        assert_eq!(d.data_broadcast_id, 0x000C);
        assert_eq!(d.selector_bytes(), &[0xAA, 0xBB, 0xCC][..]);
        assert_eq!(d.typed_selector(), IdSelector::Raw(&[0xAA, 0xBB, 0xCC]));
    }

    #[test]
    fn parse_accepts_empty_raw_selector() {
        // Non-SSU id with no selector bytes.
        let bytes = [TAG, 0x02, 0x00, 0x0B];
        let d = DataBroadcastIdDescriptor::parse(&bytes).unwrap();
        assert_eq!(d.data_broadcast_id, 0x000B);
        assert!(d.selector_bytes().is_empty());
        assert_eq!(d.typed_selector(), IdSelector::Raw(&[]));
    }

    #[test]
    fn data_broadcast_id_name_verified() {
        assert_eq!(
            data_broadcast_id_name(0x0005),
            Some("Multiprotocol Encapsulation (MPE)")
        );
        assert_eq!(data_broadcast_id_name(0x0006), Some("Data Carousel"));
        assert_eq!(data_broadcast_id_name(0x0007), Some("Object Carousel"));
        assert_eq!(
            data_broadcast_id_name(DATA_BROADCAST_ID_SSU),
            Some("System Software Update (SSU)")
        );
        assert_eq!(
            data_broadcast_id_name(0x000B),
            Some("IP/MAC Notification (INT)")
        );
        assert_eq!(data_broadcast_id_name(0x00F0), Some("MHP Object Carousel"));
        assert_eq!(data_broadcast_id_name(0x0123), Some("HbbTV"));
    }

    #[test]
    fn data_broadcast_id_name_removed_entries_return_none() {
        assert_eq!(data_broadcast_id_name(0x00F1), None);
        assert_eq!(data_broadcast_id_name(0x00F2), None);
        assert_eq!(data_broadcast_id_name(0x00F3), None);
        assert_eq!(data_broadcast_id_name(0x00F4), None);
    }

    #[test]
    fn data_broadcast_id_name_unknown() {
        assert_eq!(data_broadcast_id_name(0x0000), None);
        assert_eq!(data_broadcast_id_name(0xFFFF), None);
    }

    #[test]
    fn parse_rejects_wrong_tag() {
        let err = DataBroadcastIdDescriptor::parse(&[0x65, 0x02, 0x00, 0x0A]).unwrap_err();
        assert!(matches!(err, Error::InvalidDescriptor { tag: 0x65, .. }));
    }

    #[test]
    fn parse_rejects_short_buffer() {
        let err = DataBroadcastIdDescriptor::parse(&[TAG]).unwrap_err();
        assert!(matches!(err, Error::BufferTooShort(..)));
    }

    #[test]
    fn parse_rejects_body_too_short() {
        // length=1: not even the 16-bit id fits.
        let err = DataBroadcastIdDescriptor::parse(&[TAG, 0x01, 0x00]).unwrap_err();
        assert!(matches!(err, Error::InvalidDescriptor { .. }));
    }

    #[test]
    fn parse_rejects_length_overrun() {
        // length=5 but only 3 payload bytes available.
        let err = DataBroadcastIdDescriptor::parse(&[TAG, 0x05, 0x00, 0x0B, 0xAA]).unwrap_err();
        assert!(matches!(err, Error::BufferTooShort(..)));
    }

    #[test]
    fn raw_round_trip() {
        let d = DataBroadcastIdDescriptor::assemble(0x0123, &[0xDE, 0xAD, 0xBE, 0xEF]);
        let mut buf = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut buf).unwrap();
        let re = DataBroadcastIdDescriptor::parse(&buf).unwrap();
        assert_eq!(d, re);
    }

    #[test]
    fn serialize_rejects_too_small_buffer() {
        let d = DataBroadcastIdDescriptor::assemble(0x0001, &[0x01]);
        let mut tiny = [0u8; 2];
        let err = d.serialize_into(&mut tiny).unwrap_err();
        assert!(matches!(err, Error::OutputBufferTooSmall(..)));
    }

    #[test]
    fn serialize_rejects_over_range_body() {
        // 254 selector bytes + 2 id bytes = 256 > 255.
        let sel = vec![0u8; 254];
        let d = DataBroadcastIdDescriptor::assemble(0x0001, &sel);
        let mut buf = vec![0u8; d.serialized_len()];
        let err = d.serialize_into(&mut buf).unwrap_err();
        assert!(matches!(err, Error::InvalidDescriptor { tag: TAG, .. }));
    }

    #[test]
    fn serialize_accepts_max_255_byte_body() {
        // 253 selector bytes + 2 id bytes = 255, the largest legal body.
        let sel = vec![0u8; 253];
        let d = DataBroadcastIdDescriptor::assemble(0x0001, &sel);
        assert_eq!(d.serialized_len(), HEADER_LEN + 255);
        let mut buf = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut buf).unwrap();
        assert_eq!(buf[1], 0xFF);
    }

    #[cfg(feature = "serde")]
    #[test]
    fn serde_serialize_is_stable() {
        let d = DataBroadcastIdDescriptor::assemble(0x000B, &[0x01, 0x02]);
        let json = serde_json::to_string(&d).unwrap();
        assert!(json.contains("\"data_broadcast_id\""));
        assert!(json.contains("\"id_selector\""));
        assert!(json.contains("11"));
    }

    // ── SsuIdSelector (data_broadcast_id = 0x000A) ───────────────────────────

    /// Hand-built wire bytes for an SSU id_selector with one OUI entry and
    /// no private data.
    ///
    /// Wire layout (inside the descriptor body, after the 2-byte
    /// data_broadcast_id field):
    ///
    /// ```text
    /// [0]    OUI_data_length = 0x09  (9 bytes = 1 entry × 6 fixed + 3 selector)
    /// [1..4] OUI = 00:15:0A
    /// [4]    0x02 = reserved(4)|update_type(4=0x2, UNT carousel)
    /// [5]    0x61 = reserved(2)|uvf(1=1)|uversion(5=0x01)
    ///              i.e. 0b00_1_00001 = 0x21 ... wait:
    ///              uvf bit5 = 0x20, uversion = 0x01 → 0x21
    /// [6]    selector_length = 0x03
    /// [7..10] selector bytes = AA BB CC
    /// [10]   (OUI loop ends; private_data empty)
    /// Total = 10 bytes
    /// ```
    fn sample_ssu_selector() -> SsuIdSelector<'static> {
        SsuIdSelector {
            oui_entries: vec![SsuOuiEntry::new(
                [0x00, 0x15, 0x0A],
                UpdateType::UntCarousel,
                true,
                0x01,
                &[0xAA, 0xBB, 0xCC],
            )],
            private_data: &[],
        }
    }

    #[test]
    fn ssu_selector_hand_built_byte_anchor() {
        // OUI_data_length=9 (= 6 fixed + 3 selector), OUI=00:15:0A,
        // byte3=0x02 (update_type=2), byte4=0x21 (uvf=1,uversion=1),
        // selector_length=3, AA BB CC.
        #[rustfmt::skip]
        let expected: &[u8] = &[
            0x09,                   // OUI_data_length = 9
            0x00, 0x15, 0x0A,       // OUI
            0xF2,                   // reserved(1111)|update_type(2)
            0xE1,                   // reserved(11)|uvf(1)|uversion(1)
            0x03,                   // selector_length = 3
            0xAA, 0xBB, 0xCC,       // selector bytes
        ];
        let s = sample_ssu_selector();
        let mut buf = vec![0u8; s.serialized_len()];
        s.serialize_into(&mut buf).unwrap();
        assert_eq!(buf.as_slice(), expected);
        let re = SsuIdSelector::parse(expected).unwrap();
        assert_eq!(re, s);
    }

    #[test]
    fn ssu_selector_round_trip() {
        let s = sample_ssu_selector();
        let mut buf = vec![0u8; s.serialized_len()];
        s.serialize_into(&mut buf).unwrap();
        let re = SsuIdSelector::parse(&buf).unwrap();
        assert_eq!(re, s);
        let mut buf2 = vec![0u8; re.serialized_len()];
        re.serialize_into(&mut buf2).unwrap();
        assert_eq!(buf, buf2, "SSU selector byte-exact re-serialize");
    }

    #[test]
    fn ssu_selector_empty_oui_loop() {
        let s = SsuIdSelector {
            oui_entries: vec![],
            private_data: &[0xDE, 0xAD],
        };
        let mut buf = vec![0u8; s.serialized_len()];
        s.serialize_into(&mut buf).unwrap();
        // OUI_data_length=0, then 2 private bytes.
        assert_eq!(buf[0], 0x00);
        assert_eq!(&buf[1..], &[0xDE, 0xAD]);
        let re = SsuIdSelector::parse(&buf).unwrap();
        assert_eq!(re, s);
    }

    #[test]
    fn ssu_selector_no_versioning_flag() {
        let s = SsuIdSelector {
            oui_entries: vec![SsuOuiEntry::new(
                [0x00, 0x00, 0x00],
                UpdateType::StandardUpdateCarousel,
                false,
                0x00,
                &[],
            )],
            private_data: &[],
        };
        let mut buf = vec![0u8; s.serialized_len()];
        s.serialize_into(&mut buf).unwrap();
        // Wire layout: [0]=OUI_data_length, [1..4]=OUI, [4]=byte3(update_type),
        // [5]=byte4(uvf|uversion), [6]=selector_length.
        // StandardUpdateCarousel.to_u8() = 0x01
        assert_eq!(buf[4], 0xF1); // byte3: reserved(1111) | update_type = 1
        assert_eq!(buf[5], 0xC0); // byte4: reserved(11) | uvf=0, uversion=0
        let re = SsuIdSelector::parse(&buf).unwrap();
        assert_eq!(re, s);
    }

    /// End-to-end: DataBroadcastIdDescriptor with data_broadcast_id=0x000A
    /// dispatches to IdSelector::Ssu.
    ///
    /// Wire layout (complete descriptor):
    ///
    /// ```text
    /// [0]    tag = 0x66
    /// [1]    length = 2 + 10 = 12
    ///           (2 for data_broadcast_id + 10 for SSU selector)
    /// [2..4] data_broadcast_id = 0x00 0x0A
    /// [4..14] SSU id_selector (OUI_data_length=9, …)
    /// ```
    #[test]
    fn descriptor_ssu_round_trip() {
        let sel = sample_ssu_selector();
        let mut sel_bytes = vec![0u8; sel.serialized_len()];
        sel.serialize_into(&mut sel_bytes).unwrap();
        let d = DataBroadcastIdDescriptor::assemble(DATA_BROADCAST_ID_SSU, &sel_bytes);
        let mut buf = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut buf).unwrap();
        // Sanity-check descriptor framing.
        assert_eq!(buf[0], TAG);
        assert_eq!(buf[1] as usize, ID_LEN + sel.serialized_len());
        assert_eq!(&buf[2..4], &[0x00, 0x0A]); // data_broadcast_id
        let re = DataBroadcastIdDescriptor::parse(&buf).unwrap();
        assert_eq!(re, d);
        // The raw id_selector decodes to the typed SSU selector.
        assert_eq!(re.typed_selector(), IdSelector::Ssu(sample_ssu_selector()));
        // Byte-identical re-serialize.
        let mut buf2 = vec![0u8; re.serialized_len()];
        re.serialize_into(&mut buf2).unwrap();
        assert_eq!(buf, buf2, "SSU descriptor byte-exact re-serialize");
    }

    #[test]
    fn ssu_selector_parse_rejects_truncated_oui_loop() {
        // OUI_data_length=6 but only 2 bytes follow.
        let bytes = &[0x06, 0x00, 0x15];
        assert!(matches!(
            SsuIdSelector::parse(bytes).unwrap_err(),
            Error::InvalidDescriptor { .. }
        ));
    }

    #[test]
    fn ssu_selector_parse_rejects_selector_overflows_oui_loop() {
        // OUI_data_length=6 (exactly 1 entry with selector_length=0),
        // but we set selector_length=5 which would overflow the oui loop.
        #[rustfmt::skip]
        let bytes = &[
            0x06,                   // OUI_data_length = 6
            0x00, 0x15, 0x0A,       // OUI
            0x02,                   // byte3
            0x21,                   // byte4
            0x05,                   // selector_length=5 — overflows OUI loop
        ];
        assert!(matches!(
            SsuIdSelector::parse(bytes).unwrap_err(),
            Error::InvalidDescriptor { .. }
        ));
    }

    #[test]
    fn ssu_selector_parse_accepts_zero_oui_entries() {
        let s = SsuIdSelector::parse(&[0x00]).unwrap();
        assert!(s.oui_entries.is_empty());
        assert!(s.private_data.is_empty());
        assert!(matches!(
            SsuIdSelector::parse(&[]).unwrap_err(),
            Error::InvalidDescriptor { .. }
        ));
    }

    #[test]
    fn ssu_selector_parse_rejects_first_entry_truncation() {
        let bytes = [0x05, 0x00, 0x15, 0x0A, 0x02, 0x21];
        assert!(matches!(
            SsuIdSelector::parse(&bytes).unwrap_err(),
            Error::InvalidDescriptor { .. }
        ));
    }

    #[test]
    fn ssu_selector_multi_entry_round_trip_with_private_data() {
        #[rustfmt::skip]
        let bytes: &[u8] = &[
            0x0F,                   // OUI_data_length = 9 + 6
            0x00, 0x0A, 0x0B,       // OUI entry 1
            0xF1,                   // reserved(1111)|update_type(1)
            0xA3,                   // reserved(10)|uvf(1)|uversion(3)
            0x03,                   // selector_length = 3
            0xAA, 0xBB, 0xCC,       // selector bytes
            0x00, 0x0A, 0x0C,       // OUI entry 2
            0x02,                   // reserved(0)|update_type(2)
            0x04,                   // reserved(0)|uvf(0)|uversion(4)
            0x00,                   // selector_length = 0
            0xDE, 0xAD,             // private_data
        ];
        let s = SsuIdSelector::parse(bytes).unwrap();
        assert_eq!(s.oui_entries.len(), 2);
        assert_eq!(s.oui_entries[0].selector, &[0xAA, 0xBB, 0xCC][..]);
        assert_eq!(s.oui_entries[1].oui, [0x00, 0x0A, 0x0C]);
        assert!(s.oui_entries[1].selector.is_empty());
        assert_eq!(s.private_data, &[0xDE, 0xAD]);
        assert_eq!(s.serialized_len(), bytes.len());
        let mut buf = vec![0u8; s.serialized_len()];
        s.serialize_into(&mut buf).unwrap();
        assert_eq!(buf, bytes);
        assert_eq!(IdSelector::Ssu(s.clone()).serialized_len(), bytes.len());
    }

    #[test]
    fn id_selector_serialized_len_covers_both_variants() {
        assert_eq!(IdSelector::Raw(&[1, 2, 3]).serialized_len(), 3);
        let s = SsuIdSelector::parse(&[0x00]).unwrap();
        assert_eq!(s.serialized_len(), 1);
        assert_eq!(
            IdSelector::Ssu(s.clone()).serialized_len(),
            s.serialized_len()
        );
    }

    #[cfg(feature = "serde")]
    #[test]
    fn ssu_descriptor_serde_json() {
        let sel = sample_ssu_selector();
        let mut sel_bytes = vec![0u8; sel.serialized_len()];
        sel.serialize_into(&mut sel_bytes).unwrap();
        let d = DataBroadcastIdDescriptor::assemble(DATA_BROADCAST_ID_SSU, &sel_bytes);
        let json = serde_json::to_string(&d).unwrap();
        assert!(json.contains("\"data_broadcast_id\":10"));
        // The typed SSU fields appear in the decoded selector's JSON.
        let decoded = d.typed_selector();
        let sj = serde_json::to_string(&decoded).unwrap();
        assert!(sj.contains("\"update_type\""));
        assert!(sj.contains("\"update_versioning_flag\":true"));
        assert!(sj.contains("\"update_version\":1"));
    }

    #[test]
    fn update_type_full_range_round_trip() {
        for v in 0u8..=0x0F {
            let ut = UpdateType::from_u8(v);
            assert_eq!(ut.to_u8(), v, "UpdateType round-trip failed for 0x{v:01X}");
        }
    }

    #[test]
    fn update_type_known_values() {
        assert_eq!(
            UpdateType::from_u8(0x0),
            UpdateType::ProprietaryUpdateSolution
        );
        assert_eq!(UpdateType::from_u8(0x1), UpdateType::StandardUpdateCarousel);
        assert_eq!(UpdateType::from_u8(0x2), UpdateType::UntCarousel);
        assert_eq!(UpdateType::from_u8(0x3), UpdateType::UntReturnChannel);
        assert_eq!(UpdateType::from_u8(0x4), UpdateType::UntInternet);
        assert_eq!(UpdateType::from_u8(0x5), UpdateType::Reserved(0x5));
        assert_eq!(
            UpdateType::StandardUpdateCarousel.name(),
            "standard update carousel"
        );
        assert_eq!(UpdateType::Reserved(0xF).name(), "reserved");
    }

    /// TS 102 006 Table 4. Both plain `reserved` regions are preserved
    /// verbatim (zero-reserved senders are no longer normalized to ones).
    #[test]
    fn ssu_reserved_preserved() {
        for r4 in 0u8..=15 {
            for r2 in 0u8..=3 {
                let bytes = [
                    0x09,
                    0x00,
                    0x15,
                    0x0A,
                    (r4 << 4) | 0x02,
                    (r2 << 6) | 0x21,
                    0x03,
                    0xAA,
                    0xBB,
                    0xCC,
                ];
                let d = SsuIdSelector::parse(&bytes).unwrap();
                assert_eq!(
                    (
                        d.oui_entries[0].reserved_4.get(),
                        d.oui_entries[0].reserved_2.get()
                    ),
                    (u64::from(r4), u64::from(r2))
                );
                let mut out = vec![0u8; d.serialized_len()];
                d.serialize_into(&mut out).unwrap();
                assert_eq!(out, bytes);
            }
        }
    }

    /// Default-constructed entries carry the (unverified, current) all-ones
    /// reserved fill: see `SSU_RESERVED_4_DEFAULT`.
    #[test]
    fn ssu_default_is_current_convention_value() {
        let s = sample_ssu_selector();
        let mut out = vec![0u8; s.serialized_len()];
        s.serialize_into(&mut out).unwrap();
        assert_eq!(
            out,
            [0x09, 0x00, 0x15, 0x0A, 0xF2, 0xE1, 0x03, 0xAA, 0xBB, 0xCC]
        );
    }
}
