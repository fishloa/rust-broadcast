//! Linkage Descriptor — ETSI EN 300 468 §6.2.19 (tag 0x4A).
//!
//! Carried inside NIT (network linkage), BAT (bouquet linkage) and
//! SDT (service replacement / premiere hand-over).
//!
//! Conditional inner structures (§6.2.19.2–4):
//! - `linkage_type == 0x08` → [`MobileHandOverInfo`] (Table 61)
//! - `linkage_type == 0x0D` → [`EventLinkageInfo`]    (Table 64)
//! - `linkage_type 0x0E..=0x1F` → [`ExtendedEventLinkageInfo`] (Table 65)
//!
//! Companion standards define the bytes after the fixed fields for
//! `linkage_type` 0x09..=0x0C, 0x20 and 0x21; [`LinkageDescriptor::typed_data`]
//! reads them as the typed variants of [`LinkageData`] (each type cites its
//! clause and table). `0x80..=0xFE` is user defined.
//! Every other value has no conditional block: its bytes are the
//! `private_data_byte` tail.
//!
//! Build a companion linkage from typed values and read it back:
//!
//! ```
//! use broadcast_core::{Parse, Serialize};
//! use dvb_si::descriptors::linkage::{
//!     LinkageData, LinkageDescriptor, LinkageType, SsuLinkage, SsuLinkageOui,
//! };
//!
//! let ssu = SsuLinkage::new(vec![SsuLinkageOui::new([0x00, 0x01, 0x5A], &[])], &[]);
//! let link = LinkageDescriptor {
//!     transport_stream_id: 1,
//!     original_network_id: 0x20FA,
//!     service_id: 0x01FF,
//!     linkage_type: LinkageType::SsuService,
//!     linkage_data: LinkageData::SsuService(ssu.clone()),
//!     private_data: &[],
//! };
//! let bytes = link.try_to_bytes().unwrap();
//! let read = LinkageDescriptor::parse(&bytes).unwrap();
//! assert_eq!(read.typed_data(), LinkageData::SsuService(ssu));
//! ```

mod companion;

pub use companion::{
    BOOTSTRAP_RESERVED_BITS, BootstrapType, FontLinkage, IpMacLinkage, IpMacPlatform,
    IpMacScanLinkage, LinkedFont, NativeIpLinkage, PlatformName, ScanTableType, SsuLinkage,
    SsuLinkageOui, SsuScanLinkage,
};

use super::descriptor_body;
use crate::error::{Error, Result};
use crate::wire::U16_LEN;
use alloc::vec::Vec;
use broadcast_core::len::{need_in, need_out};
use broadcast_core::reserved::ReservedOnes;
use broadcast_core::{Parse, Serialize};

/// Descriptor tag for linkage_descriptor.
pub const TAG: u8 = 0x4A;
const HEADER_LEN: usize = 2;
const FIXED_FIELDS_LEN: usize = 7;

const HANDOVER_TYPE_MASK: u8 = 0xF0;
/// `hand_over_type(4)` field *value* mask: bits `[7:4]` before the shift,
/// so a `HandOverType::Reserved(v)` payload's high bits cannot wrap out and
/// its low bits cannot bleed into the reserved/origin bits (r03-W2).
const HANDOVER_TYPE_VALUE_MASK: u8 = 0x0F;
const ORIGIN_TYPE_MASK: u8 = 0x01;
const RESERVED_HANDOVER_MASK: u8 = 0x0E;
const RESERVED_HANDOVER_SHIFT: u8 = 1;
/// Width of the mobile hand-over `reserved_future_use` (3 bits).
pub const RESERVED_HANDOVER_BITS: u32 = 3;
/// Spec default of the mobile hand-over `reserved_future_use`(3): all ones
/// (EN 300 468 V1.12.1-V1.20.1 Table 61; audit
/// `private/specs-verified/dvb/dvb-si/reserved-bits-edition-audit.md` §6.1, class A).
pub const RESERVED_HANDOVER_DEFAULT: ReservedOnes<RESERVED_HANDOVER_BITS> =
    ReservedOnes::<RESERVED_HANDOVER_BITS>::FILL;

const TARGET_LISTED_MASK: u8 = 0x80;
const EVENT_SIMULCAST_MASK: u8 = 0x40;
const RESERVED_EVENT_MASK: u8 = 0x3F;
/// Width of the event-linkage `reserved_future_use` (6 bits).
pub const RESERVED_EVENT_BITS: u32 = 6;
/// Spec default of the event-linkage `reserved_future_use`(6) (`reserved`
/// before V1.17.1): all ones (EN 300 468 V1.12.1-V1.20.1 Table 64; audit
/// `private/specs-verified/dvb/dvb-si/reserved-bits-edition-audit.md` §6.1, class B: renamed only).
pub const RESERVED_EVENT_DEFAULT: ReservedOnes<RESERVED_EVENT_BITS> =
    ReservedOnes::<RESERVED_EVENT_BITS>::FILL;

const EXT_TARGET_LISTED_MASK: u8 = 0x80;
const EXT_EVENT_SIMULCAST_MASK: u8 = 0x40;
const EXT_LINK_TYPE_MASK: u8 = 0x30;
const EXT_TARGET_ID_TYPE_MASK: u8 = 0x0C;
const EXT_ONID_FLAG_MASK: u8 = 0x02;
const EXT_SID_FLAG_MASK: u8 = 0x01;
/// Width of a 16-bit wire field, bytes.
/// Width of a one-byte flags field.
const FLAGS_LEN: usize = 1;
/// Offset of the flags byte that follows `target_event_id`.
const FLAGS_OFFSET: usize = U16_LEN;
/// Shift of `hand_over_type` in the mobile hand-over flags byte.
const HANDOVER_TYPE_SHIFT: u8 = 4;
/// Shift of `link_type` in the extended-event flags byte.
const EXT_LINK_TYPE_SHIFT: u8 = 4;
/// Shift of `target_id_type` in the extended-event flags byte.
const EXT_TARGET_ID_TYPE_SHIFT: u8 = 2;
/// Mask of a 2-bit type field's value.
const TYPE_VALUE_MASK: u8 = 0x03;
/// First `hand_over_type` value that carries a `network_id`.
const HANDOVER_TYPE_WITH_NETWORK_ID_FIRST: u8 = 0x01;
/// Last `hand_over_type` value that carries a `network_id`.
const HANDOVER_TYPE_WITH_NETWORK_ID_LAST: u8 = 0x03;
/// First privately defined `linkage_type` value.
const LINKAGE_TYPE_PRIVATE_FIRST: u8 = 0x80;
/// Last privately defined `linkage_type` value.
const LINKAGE_TYPE_PRIVATE_LAST: u8 = 0xFE;
/// Offset of `original_network_id` in the fixed fields.
const ORIGINAL_NETWORK_ID_OFFSET: usize = U16_LEN;
/// Offset of `service_id` in the fixed fields.
const SERVICE_ID_OFFSET: usize = ORIGINAL_NETWORK_ID_OFFSET + U16_LEN;
/// Offset of `linkage_type` in the fixed fields.
const LINKAGE_TYPE_OFFSET: usize = SERVICE_ID_OFFSET + U16_LEN;

/// Linkage type — ETSI EN 300 468 Table 60.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum LinkageType {
    /// 0x01 — information service.
    InformationService,
    /// 0x02 — EPG service.
    EpgService,
    /// 0x03 — CA replacement service.
    CaReplacementService,
    /// 0x04 — TS containing complete network/bouquet SI.
    TsContainingCompleteSi,
    /// 0x05 — service replacement service.
    ServiceReplacementService,
    /// 0x06 — data broadcast service.
    DataBroadcastService,
    /// 0x07 — RCS map.
    RcsMap,
    /// 0x08 — mobile hand-over.
    MobileHandOver,
    /// 0x09 — SSU service.
    SsuService,
    /// 0x0A — TS containing SSU BAT or NIT.
    TsContainingSsuBatOrNit,
    /// 0x0B — IP/MAC notification service.
    IpMacNotificationService,
    /// 0x0C — TS containing INT BAT or NIT.
    TsContainingIntBatOrNit,
    /// 0x0D — event linkage.
    EventLinkage,
    /// 0x0E..=0x1F — extended event linkage.
    ExtendedEventLinkage(u8),
    /// 0x20 — downloadable font info linkage.
    DownloadableFontInfoLinkage,
    /// 0x21 — Native IP bootstrap MPE stream.
    NativeIpBootstrapMpeStream,
    /// Reserved/unallocated wire value, preserved verbatim for round-trip.
    Reserved(u8),
}

impl LinkageType {
    #[must_use]
    /// Creates a value from a wire byte, preserving every possible
    /// byte value for lossless round-trip.
    pub fn from_u8(v: u8) -> Self {
        match v {
            0x01 => Self::InformationService,
            0x02 => Self::EpgService,
            0x03 => Self::CaReplacementService,
            0x04 => Self::TsContainingCompleteSi,
            0x05 => Self::ServiceReplacementService,
            0x06 => Self::DataBroadcastService,
            0x07 => Self::RcsMap,
            0x08 => Self::MobileHandOver,
            0x09 => Self::SsuService,
            0x0A => Self::TsContainingSsuBatOrNit,
            0x0B => Self::IpMacNotificationService,
            0x0C => Self::TsContainingIntBatOrNit,
            0x0D => Self::EventLinkage,
            0x0E..=0x1F => Self::ExtendedEventLinkage(v),
            0x20 => Self::DownloadableFontInfoLinkage,
            0x21 => Self::NativeIpBootstrapMpeStream,
            v => Self::Reserved(v),
        }
    }

    #[must_use]
    /// Returns the wire byte for this value.
    pub const fn to_u8(self) -> u8 {
        match self {
            Self::InformationService => 0x01,
            Self::EpgService => 0x02,
            Self::CaReplacementService => 0x03,
            Self::TsContainingCompleteSi => 0x04,
            Self::ServiceReplacementService => 0x05,
            Self::DataBroadcastService => 0x06,
            Self::RcsMap => 0x07,
            Self::MobileHandOver => 0x08,
            Self::SsuService => 0x09,
            Self::TsContainingSsuBatOrNit => 0x0A,
            Self::IpMacNotificationService => 0x0B,
            Self::TsContainingIntBatOrNit => 0x0C,
            Self::EventLinkage => 0x0D,
            Self::ExtendedEventLinkage(v) => v,
            Self::DownloadableFontInfoLinkage => 0x20,
            Self::NativeIpBootstrapMpeStream => 0x21,
            Self::Reserved(v) => v,
        }
    }

    #[must_use]
    /// Returns a human-readable spec name for this value.
    pub fn name(self) -> &'static str {
        match self {
            Self::InformationService => "information service",
            Self::EpgService => "EPG service",
            Self::CaReplacementService => "CA replacement service",
            Self::TsContainingCompleteSi => "TS containing complete network/bouquet SI",
            Self::ServiceReplacementService => "service replacement service",
            Self::DataBroadcastService => "data broadcast service",
            Self::RcsMap => "RCS map",
            Self::MobileHandOver => "mobile hand-over",
            Self::SsuService => "SSU service",
            Self::TsContainingSsuBatOrNit => "TS containing SSU BAT or NIT",
            Self::IpMacNotificationService => "IP/MAC notification service",
            Self::TsContainingIntBatOrNit => "TS containing INT BAT or NIT",
            Self::EventLinkage => "event linkage",
            Self::ExtendedEventLinkage(_) => "extended event linkage",
            Self::DownloadableFontInfoLinkage => "downloadable font info linkage",
            Self::NativeIpBootstrapMpeStream => "Native IP bootstrap MPE stream",
            Self::Reserved(_) => "reserved",
        }
    }
}
broadcast_core::impl_spec_display!(LinkageType, ExtendedEventLinkage, Reserved);

/// Hand-over type — ETSI EN 300 468 Table 62.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum HandOverType {
    /// 0x1 — DVB hand-over to an identical service in a neighbouring country.
    DvbIdenticalNeighbouringCountry,
    /// 0x2 — DVB hand-over to a local variation of the same service.
    DvbLocalVariation,
    /// 0x3 — DVB hand-over to an associated service.
    DvbAssociatedService,
    /// Reserved/unallocated wire value, preserved verbatim for round-trip.
    Reserved(u8),
}

impl HandOverType {
    #[must_use]
    /// Creates a value from a wire byte, preserving every possible
    /// byte value for lossless round-trip.
    pub fn from_u8(v: u8) -> Self {
        match v {
            0x1 => Self::DvbIdenticalNeighbouringCountry,
            0x2 => Self::DvbLocalVariation,
            0x3 => Self::DvbAssociatedService,
            v => Self::Reserved(v),
        }
    }

    #[must_use]
    /// Returns the wire byte for this value.
    pub const fn to_u8(self) -> u8 {
        match self {
            Self::DvbIdenticalNeighbouringCountry => 0x1,
            Self::DvbLocalVariation => 0x2,
            Self::DvbAssociatedService => 0x3,
            Self::Reserved(v) => v,
        }
    }

    #[must_use]
    /// Returns a human-readable spec name for this value.
    pub fn name(self) -> &'static str {
        match self {
            Self::DvbIdenticalNeighbouringCountry => {
                "DVB hand-over to an identical service in a neighbouring country"
            }
            Self::DvbLocalVariation => "DVB hand-over to a local variation of the same service",
            Self::DvbAssociatedService => "DVB hand-over to an associated service",
            Self::Reserved(_) => "reserved",
        }
    }
}
broadcast_core::impl_spec_display!(HandOverType, Reserved);

/// Link type — ETSI EN 300 468 Table 66.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum LinkType {
    /// 0 — SD (linkage_type 0x0E) or UHD (linkage_type 0x0F).
    SdOrUhd,
    /// 1 — HD (linkage_type 0x0E) or service frame compatible
    /// plano-stereoscopic (linkage_type 0x0F).
    HdOrServiceFrameCompatible,
    /// 2 — frame compatible plano-stereoscopic H.264/AVC (linkage_type 0x0E).
    FrameCompatiblePlanoStereoscopic,
    /// 3 — service compatible plano-stereoscopic MVC (linkage_type 0x0E).
    ServiceCompatiblePlanoStereoscopicMvc,
    /// Reserved/unallocated wire value, preserved verbatim for round-trip.
    Reserved(u8),
}

impl LinkType {
    #[must_use]
    /// Creates a value from a wire byte, preserving every possible
    /// byte value for lossless round-trip.
    pub fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::SdOrUhd,
            1 => Self::HdOrServiceFrameCompatible,
            2 => Self::FrameCompatiblePlanoStereoscopic,
            3 => Self::ServiceCompatiblePlanoStereoscopicMvc,
            v => Self::Reserved(v),
        }
    }

    #[must_use]
    /// Returns the wire byte for this value.
    pub const fn to_u8(self) -> u8 {
        match self {
            Self::SdOrUhd => 0,
            Self::HdOrServiceFrameCompatible => 1,
            Self::FrameCompatiblePlanoStereoscopic => 2,
            Self::ServiceCompatiblePlanoStereoscopicMvc => 3,
            Self::Reserved(v) => v,
        }
    }

    #[must_use]
    /// Returns a human-readable spec name for this value.
    pub fn name(self) -> &'static str {
        match self {
            Self::SdOrUhd => "SD (0x0E) / UHD (0x0F)",
            Self::HdOrServiceFrameCompatible => {
                "HD (0x0E) / service frame compatible plano-stereoscopic (0x0F)"
            }
            Self::FrameCompatiblePlanoStereoscopic => {
                "frame compatible plano-stereoscopic H.264/AVC"
            }
            Self::ServiceCompatiblePlanoStereoscopicMvc => {
                "service compatible plano-stereoscopic MVC"
            }
            Self::Reserved(_) => "reserved",
        }
    }
}
broadcast_core::impl_spec_display!(LinkType, Reserved);

/// Target id type — ETSI EN 300 468 Table 67.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum TargetIdType {
    /// 0 — use transport_stream_id.
    UseTransportStreamId,
    /// 1 — use target_transport_stream_id.
    UseTargetTransportStreamId,
    /// 2 — match any transport_stream_id (wildcard).
    MatchAnyTransportStreamId,
    /// 3 — use user_defined_id.
    UseUserDefinedId,
    /// Reserved/unallocated wire value, preserved verbatim for round-trip.
    Reserved(u8),
}

impl TargetIdType {
    #[must_use]
    /// Creates a value from a wire byte, preserving every possible
    /// byte value for lossless round-trip.
    pub fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::UseTransportStreamId,
            1 => Self::UseTargetTransportStreamId,
            2 => Self::MatchAnyTransportStreamId,
            3 => Self::UseUserDefinedId,
            v => Self::Reserved(v),
        }
    }

    #[must_use]
    /// Returns the wire byte for this value.
    pub const fn to_u8(self) -> u8 {
        match self {
            Self::UseTransportStreamId => 0,
            Self::UseTargetTransportStreamId => 1,
            Self::MatchAnyTransportStreamId => 2,
            Self::UseUserDefinedId => 3,
            Self::Reserved(v) => v,
        }
    }

    #[must_use]
    /// Returns a human-readable spec name for this value.
    pub fn name(self) -> &'static str {
        match self {
            Self::UseTransportStreamId => "use transport_stream_id",
            Self::UseTargetTransportStreamId => "use target_transport_stream_id",
            Self::MatchAnyTransportStreamId => "match any transport_stream_id (wildcard)",
            Self::UseUserDefinedId => "use user_defined_id",
            Self::Reserved(_) => "reserved",
        }
    }
}
broadcast_core::impl_spec_display!(TargetIdType, Reserved);

/// Mobile hand-over info — EN 300 468 Table 61 (`linkage_type == 0x08`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct MobileHandOverInfo {
    /// `reserved_future_use`(3) between `hand_over_type` and `origin_type`
    /// (3 bits, right-aligned). Captured on parse, re-emitted verbatim;
    /// [`MobileHandOverInfo::new`] defaults to [`RESERVED_HANDOVER_DEFAULT`].
    pub reserved_future_use: ReservedOnes<RESERVED_HANDOVER_BITS>,
    /// hand_over_type — 4 bits `[7:4]`.  See Table 62.
    pub hand_over_type: HandOverType,
    /// origin_type — 1 bit `[0]`.  `false` = NIT, `true` = SDT (Table 63).
    pub origin_type: bool,
    /// network_id — 16 bits, present only when hand_over_type in {1, 2, 3}.
    pub network_id: Option<u16>,
    /// initial_service_id — present only when `origin_type == false` (NIT).
    pub initial_service_id: Option<u16>,
}

impl MobileHandOverInfo {
    /// Build with the spec-default reserved bits (all ones).
    #[must_use]
    pub const fn new(
        hand_over_type: HandOverType,
        origin_type: bool,
        network_id: Option<u16>,
        initial_service_id: Option<u16>,
    ) -> Self {
        Self {
            reserved_future_use: RESERVED_HANDOVER_DEFAULT,
            hand_over_type,
            origin_type,
            network_id,
            initial_service_id,
        }
    }

    fn serialized_len(&self) -> usize {
        1 + self.network_id.map_or(0, |_| 2) + self.initial_service_id.map_or(0, |_| 2)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "MobileHandOverInfo")?;
        let flags_byte = (broadcast_core::len::fit_mask(
            self.hand_over_type.to_u8(),
            HANDOVER_TYPE_VALUE_MASK,
            "hand_over_type",
        )? << HANDOVER_TYPE_SHIFT)
            | ((self.reserved_future_use.get() as u8) << RESERVED_HANDOVER_SHIFT)
            | u8::from(self.origin_type);
        buf[0] = flags_byte;
        let mut pos = 1;
        if let Some(nid) = self.network_id {
            buf[pos..pos + U16_LEN].copy_from_slice(&nid.to_be_bytes());
            pos += U16_LEN;
        }
        if let Some(sid) = self.initial_service_id {
            buf[pos..pos + U16_LEN].copy_from_slice(&sid.to_be_bytes());
        }
        Ok(len)
    }
}

/// Event linkage info — EN 300 468 Table 64 (`linkage_type == 0x0D`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct EventLinkageInfo {
    /// `reserved_future_use`(6) after `event_simulcast` (6 bits,
    /// right-aligned). Captured on parse, re-emitted verbatim;
    /// [`EventLinkageInfo::new`] defaults to [`RESERVED_EVENT_DEFAULT`].
    pub reserved_future_use: ReservedOnes<RESERVED_EVENT_BITS>,
    /// target_event_id — 16 bits.
    pub target_event_id: u16,
    /// target_listed — 1 bit `[7]`.
    pub target_listed: bool,
    /// event_simulcast — 1 bit `[6]`.
    pub event_simulcast: bool,
}

impl EventLinkageInfo {
    /// Build with the spec-default reserved bits (all ones).
    #[must_use]
    pub const fn new(target_event_id: u16, target_listed: bool, event_simulcast: bool) -> Self {
        Self {
            reserved_future_use: RESERVED_EVENT_DEFAULT,
            target_event_id,
            target_listed,
            event_simulcast,
        }
    }

    const SERIALIZED_LEN: usize = 3;

    fn serialized_len(&self) -> usize {
        Self::SERIALIZED_LEN
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        need_out(buf, Self::SERIALIZED_LEN, "EventLinkageInfo")?;
        buf[0..2].copy_from_slice(&self.target_event_id.to_be_bytes());
        let mut byte2: u8 = self.reserved_future_use.get() as u8;
        if self.target_listed {
            byte2 |= TARGET_LISTED_MASK;
        }
        if self.event_simulcast {
            byte2 |= EVENT_SIMULCAST_MASK;
        }
        buf[FLAGS_OFFSET] = byte2;
        Ok(Self::SERIALIZED_LEN)
    }
}

/// Target identification — EN 300 468 Table 65 inner conditional fields.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum TargetId {
    /// `target_id_type == 3` — user_defined_id (16 bits).
    #[non_exhaustive]
    UserDefined {
        /// User-defined target service identifier.
        user_defined_id: u16,
        /// `original_network_id_flag` as it sits on the wire. With
        /// `target_id_type == 3` it selects no field (the ONID is never
        /// present) but the bit is still transmitted; kept so a parsed
        /// descriptor re-serializes byte-identically (`8E` stays `8E`).
        /// [`TargetId::user_defined`] defaults it to `false`.
        original_network_id_flag: bool,
        /// `service_id_flag` as it sits on the wire; see
        /// `original_network_id_flag`. Defaults to `false`.
        service_id_flag: bool,
    },
    /// `target_id_type != 3` — DVB addressing with optional sub-fields.
    Dvb {
        /// `target_id_type` value (0, 1, or 2).  See Table 67.
        target_id_type: TargetIdType,
        /// target_transport_stream_id — present when `target_id_type == 1`.
        target_transport_stream_id: Option<u16>,
        /// target_original_network_id — present when `original_network_id_flag == 1`.
        target_original_network_id: Option<u16>,
        /// target_service_id — present when `service_id_flag == 1`.
        target_service_id: Option<u16>,
    },
}

impl TargetId {
    /// Build a `target_id_type == 3` target with both (meaningless) flag bits
    /// clear.
    #[must_use]
    pub const fn user_defined(user_defined_id: u16) -> Self {
        TargetId::UserDefined {
            user_defined_id,
            original_network_id_flag: false,
            service_id_flag: false,
        }
    }

    /// Wire `target_id_type` this target encodes.
    #[must_use]
    pub fn target_id_type(&self) -> TargetIdType {
        match self {
            TargetId::UserDefined { .. } => TargetIdType::UseUserDefinedId,
            TargetId::Dvb { target_id_type, .. } => *target_id_type,
        }
    }

    /// Wire `target_original_network_id` (present iff the `onid` flag was set).
    #[must_use]
    pub fn target_original_network_id(&self) -> Option<u16> {
        match self {
            TargetId::UserDefined { .. } => None,
            TargetId::Dvb {
                target_original_network_id,
                ..
            } => *target_original_network_id,
        }
    }

    /// Wire `target_service_id` (present iff the `sid` flag was set).
    #[must_use]
    pub fn target_service_id(&self) -> Option<u16> {
        match self {
            TargetId::UserDefined { .. } => None,
            TargetId::Dvb {
                target_service_id, ..
            } => *target_service_id,
        }
    }

    fn serialized_len(&self) -> usize {
        match self {
            TargetId::UserDefined { .. } => 2,
            TargetId::Dvb {
                target_transport_stream_id,
                target_original_network_id,
                target_service_id,
                ..
            } => {
                usize::from(target_transport_stream_id.is_some()) * 2
                    + usize::from(target_original_network_id.is_some()) * 2
                    + usize::from(target_service_id.is_some()) * 2
            }
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "TargetId")?;
        match self {
            TargetId::UserDefined {
                user_defined_id, ..
            } => {
                buf[..2].copy_from_slice(&user_defined_id.to_be_bytes());
            }
            TargetId::Dvb {
                target_transport_stream_id,
                target_original_network_id,
                target_service_id,
                ..
            } => {
                let ts_len = target_transport_stream_id.map_or(0, |_| U16_LEN);
                let onid_len = target_original_network_id.map_or(0, |_| U16_LEN);
                if let Some(ts_id) = target_transport_stream_id {
                    buf[..2].copy_from_slice(&ts_id.to_be_bytes());
                }
                if let Some(onid) = target_original_network_id {
                    buf[ts_len..ts_len + U16_LEN].copy_from_slice(&onid.to_be_bytes());
                }
                if let Some(sid) = target_service_id {
                    let off = ts_len + onid_len;
                    buf[off..off + U16_LEN].copy_from_slice(&sid.to_be_bytes());
                }
            }
        }
        Ok(len)
    }
}

/// One entry in the extended event linkage loop — EN 300 468 Table 65.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ExtendedEventLinkageEntry {
    /// target_event_id — 16 bits.
    pub target_event_id: u16,
    /// target_listed — 1 bit `[7]`.
    pub target_listed: bool,
    /// event_simulcast — 1 bit `[6]`.
    pub event_simulcast: bool,
    /// link_type — 2 bits `[5:4]`.  See Table 66.
    pub link_type: LinkType,
    /// Conditional target identification; the wire `target_id_type`,
    /// `original_network_id_flag` and `service_id_flag` bits are derived from
    /// this field, so a flag can never contradict the bytes actually written
    /// (r03-W5).
    pub target_id: TargetId,
}

impl ExtendedEventLinkageEntry {
    fn serialized_len(&self) -> usize {
        U16_LEN + FLAGS_LEN + self.target_id.serialized_len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let flags_byte_len = U16_LEN + FLAGS_LEN;
        need_out(buf, flags_byte_len, "ExtendedEventLinkageEntry")?;
        buf[0..2].copy_from_slice(&self.target_event_id.to_be_bytes());
        let mut byte2: u8 = 0;
        if self.target_listed {
            byte2 |= EXT_TARGET_LISTED_MASK;
        }
        if self.event_simulcast {
            byte2 |= EXT_EVENT_SIMULCAST_MASK;
        }
        byte2 |=
            broadcast_core::len::fit_mask(self.link_type.to_u8(), TYPE_VALUE_MASK, "link_type")?
                << EXT_LINK_TYPE_SHIFT;
        byte2 |= broadcast_core::len::fit_mask(
            self.target_id.target_id_type().to_u8(),
            TYPE_VALUE_MASK,
            "target_id_type",
        )? << EXT_TARGET_ID_TYPE_SHIFT;
        let (onid_flag, sid_flag) = match &self.target_id {
            // No ONID/SID field exists for user_defined_id; the flag bits are
            // still on the wire and are carried verbatim.
            TargetId::UserDefined {
                original_network_id_flag,
                service_id_flag,
                ..
            } => (*original_network_id_flag, *service_id_flag),
            other => (
                other.target_original_network_id().is_some(),
                other.target_service_id().is_some(),
            ),
        };
        if onid_flag {
            byte2 |= EXT_ONID_FLAG_MASK;
        }
        if sid_flag {
            byte2 |= EXT_SID_FLAG_MASK;
        }
        buf[FLAGS_OFFSET] = byte2;
        let tid_written = self
            .target_id
            .serialize_into(&mut buf[FLAGS_OFFSET + FLAGS_LEN..])?;
        Ok(U16_LEN + FLAGS_LEN + tid_written)
    }
}

/// Extended event linkage info — EN 300 468 Table 65
/// (`linkage_type 0x0E..=0x1F`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ExtendedEventLinkageInfo {
    /// Entries in the extended event linkage loop.
    pub entries: Vec<ExtendedEventLinkageEntry>,
}

impl ExtendedEventLinkageInfo {
    fn serialized_len(&self) -> usize {
        1 + self
            .entries
            .iter()
            .map(|e| e.serialized_len())
            .sum::<usize>()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let loop_len: usize = self.entries.iter().map(|e| e.serialized_len()).sum();
        let total = 1 + loop_len;
        need_out(buf, total, "ExtendedEventLinkageInfo")?;
        buf[0] = broadcast_core::len::fit_u8(loop_len, "linkage_extended_event_loop_length")?;
        let mut pos = 1;
        for entry in &self.entries {
            let written = entry.serialize_into(&mut buf[pos..])?;
            pos += written;
        }
        Ok(total)
    }
}

/// The bytes of a `linkage_descriptor` that depend on `linkage_type`.
///
/// [`LinkageDescriptor::parse`] fills the EN 300 468 variants
/// (`MobileHandOver`, `EventLinkage`, `ExtendedEventLinkage`, `None`) and, for
/// the types whose content another standard or a user defines, the deprecated
/// `Other`. [`LinkageDescriptor::typed_data`] turns `Other` into one of the
/// typed variants, `UserDefined` or `Unparsed`. Serialization accepts every
/// variant, so a descriptor is built from the typed ones.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub enum LinkageData<'a> {
    /// `linkage_type == 0x08` — mobile hand-over info (Table 61).
    MobileHandOver(MobileHandOverInfo),
    /// `linkage_type == 0x0D` — event linkage info (Table 64).
    EventLinkage(EventLinkageInfo),
    /// `linkage_type 0x0E..=0x1F` — extended event linkage info (Table 65).
    ExtendedEventLinkage(ExtendedEventLinkageInfo),
    /// No conditional block — `private_data` starts immediately after the
    /// fixed fields.
    None,
    /// The whole tail, uninterpreted, for `linkage_type` 0x09..=0x0C, 0x20,
    /// 0x21 and the user-defined 0x80..=0xFE; `private_data` is then empty.
    ///
    /// **Deprecated:** read the tail through [`LinkageDescriptor::typed_data`]
    /// and build with the typed variants or `UserDefined`. The variant is
    /// removed in the next breaking version (#5270), when parsing returns the
    /// typed variants directly.
    #[deprecated(
        since = "17.5.0",
        note = "read through `LinkageDescriptor::typed_data`, build with the typed variants or `LinkageData::UserDefined`; removed in the next breaking version (#5270)"
    )]
    #[cfg_attr(feature = "serde", serde(borrow))]
    Other(&'a [u8]),
    /// `linkage_type == 0x09` — software update service (TS 102 006 Table 1).
    SsuService(SsuLinkage<'a>),
    /// `linkage_type == 0x0A` — transport stream with the software update BAT
    /// or NIT (TS 102 006 Table 2).
    SsuScan(SsuScanLinkage<'a>),
    /// `linkage_type == 0x0B` — IP/MAC notification service (EN 301 192
    /// Table 9).
    IpMacNotification(IpMacLinkage<'a>),
    /// `linkage_type == 0x0C` — transport stream with the IP/MAC notification
    /// BAT or NIT (EN 301 192 Table 10).
    IpMacScan(IpMacScanLinkage<'a>),
    /// `linkage_type == 0x20` — downloadable font info (EN 303 560 Table 19).
    DownloadableFonts(FontLinkage<'a>),
    /// `linkage_type == 0x21` — Native IP bootstrap stream (TS 103 876
    /// Table A.3.2-1).
    NativeIpBootstrap(NativeIpLinkage<'a>),
    /// Bytes of a user-defined `linkage_type` (`0x80..=0xFE`).
    UserDefined(&'a [u8]),
    /// The tail of a `linkage_type` whose layout is known, but which does not
    /// follow it. The bytes are kept and serialize unchanged.
    Unparsed {
        /// The tail as carried.
        bytes: &'a [u8],
        /// Why it is not typed.
        #[cfg_attr(
            feature = "serde",
            serde(serialize_with = "crate::descriptors::serialize_display")
        )]
        error: Error,
    },
}

impl<'a> LinkageData<'a> {
    #[expect(deprecated)]
    const fn uninterpreted(tail: &'a [u8]) -> Self {
        Self::Other(tail)
    }

    #[expect(deprecated)]
    const fn uninterpreted_tail(&self) -> Option<&'a [u8]> {
        match self {
            Self::Other(tail) => Some(tail),
            _ => None,
        }
    }

    fn serialized_len(&self) -> usize {
        match self {
            LinkageData::MobileHandOver(m) => m.serialized_len(),
            LinkageData::EventLinkage(e) => e.serialized_len(),
            LinkageData::ExtendedEventLinkage(x) => x.serialized_len(),
            LinkageData::SsuService(l) => l.serialized_len(),
            LinkageData::SsuScan(l) => l.serialized_len(),
            LinkageData::IpMacNotification(l) => l.serialized_len(),
            LinkageData::IpMacScan(l) => l.serialized_len(),
            LinkageData::DownloadableFonts(l) => l.serialized_len(),
            LinkageData::NativeIpBootstrap(l) => l.serialized_len(),
            LinkageData::UserDefined(bytes) | LinkageData::Unparsed { bytes, .. } => bytes.len(),
            _ => self.uninterpreted_tail().map_or(0, <[u8]>::len),
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        match self {
            LinkageData::MobileHandOver(m) => m.serialize_into(buf),
            LinkageData::EventLinkage(e) => e.serialize_into(buf),
            LinkageData::ExtendedEventLinkage(x) => x.serialize_into(buf),
            LinkageData::SsuService(l) => l.serialize_into(buf),
            LinkageData::SsuScan(l) => l.serialize_into(buf),
            LinkageData::IpMacNotification(l) => l.serialize_into(buf),
            LinkageData::IpMacScan(l) => l.serialize_into(buf),
            LinkageData::DownloadableFonts(l) => l.serialize_into(buf),
            LinkageData::NativeIpBootstrap(l) => l.serialize_into(buf),
            LinkageData::UserDefined(bytes) | LinkageData::Unparsed { bytes, .. } => {
                copy_tail(bytes, buf)
            }
            _ => copy_tail(self.uninterpreted_tail().unwrap_or_default(), buf),
        }
    }
}

fn copy_tail(tail: &[u8], buf: &mut [u8]) -> Result<usize> {
    need_out(buf, tail.len(), "LinkageData")?;
    buf[..tail.len()].copy_from_slice(tail);
    Ok(tail.len())
}

fn parse_mobile_handover(bytes: &[u8], end: usize) -> Result<MobileHandOverInfo> {
    if end < 1 {
        return Err(Error::InvalidDescriptor {
            tag: TAG,
            reason: "mobile hand-over info needs at least flags byte",
        });
    }
    let flags_byte = bytes[0];
    let hand_over_type =
        HandOverType::from_u8((flags_byte & HANDOVER_TYPE_MASK) >> HANDOVER_TYPE_SHIFT);
    let origin_type = (flags_byte & ORIGIN_TYPE_MASK) != 0;
    let mut pos = 1;
    let network_id = if matches!(
        hand_over_type.to_u8(),
        HANDOVER_TYPE_WITH_NETWORK_ID_FIRST..=HANDOVER_TYPE_WITH_NETWORK_ID_LAST
    ) {
        if pos + U16_LEN > end {
            return Err(Error::InvalidDescriptor {
                tag: TAG,
                reason: "mobile hand-over info with gated network_id needs at least 3 bytes",
            });
        }
        let (nid_bytes, _) = bytes
            .get(pos..)
            .and_then(|s| s.split_first_chunk::<U16_LEN>())
            .ok_or(Error::InvalidDescriptor {
                tag: TAG,
                reason: "mobile hand-over info with gated network_id needs at least 3 bytes",
            })?;
        let nid = u16::from_be_bytes(*nid_bytes);
        pos += U16_LEN;
        Some(nid)
    } else {
        None
    };
    let initial_service_id = if !origin_type {
        if pos + U16_LEN > end {
            return Err(Error::InvalidDescriptor {
                tag: TAG,
                reason: "mobile hand-over info with origin_type=NIT needs initial_service_id",
            });
        }
        let (sid_bytes, _) = bytes
            .get(pos..)
            .and_then(|s| s.split_first_chunk::<U16_LEN>())
            .ok_or(Error::InvalidDescriptor {
                tag: TAG,
                reason: "mobile hand-over info with origin_type=NIT needs initial_service_id",
            })?;
        Some(u16::from_be_bytes(*sid_bytes))
    } else {
        None
    };
    Ok(MobileHandOverInfo {
        reserved_future_use: ReservedOnes::from_bits(u64::from(
            (flags_byte & RESERVED_HANDOVER_MASK) >> RESERVED_HANDOVER_SHIFT,
        )),
        hand_over_type,
        origin_type,
        network_id,
        initial_service_id,
    })
}

fn parse_event_linkage(bytes: &[u8]) -> Result<EventLinkageInfo> {
    let (hdr, _) =
        bytes
            .split_first_chunk::<{ U16_LEN + FLAGS_LEN }>()
            .ok_or(Error::InvalidDescriptor {
                tag: TAG,
                reason: "event linkage info needs 3 bytes",
            })?;
    let target_event_id = u16::from_be_bytes([hdr[0], hdr[1]]);
    let target_listed = (hdr[FLAGS_OFFSET] & TARGET_LISTED_MASK) != 0;
    let event_simulcast = (hdr[FLAGS_OFFSET] & EVENT_SIMULCAST_MASK) != 0;
    Ok(EventLinkageInfo {
        reserved_future_use: ReservedOnes::from_bits(u64::from(
            hdr[FLAGS_OFFSET] & RESERVED_EVENT_MASK,
        )),
        target_event_id,
        target_listed,
        event_simulcast,
    })
}

fn parse_extended_event_linkage(bytes: &[u8]) -> Result<ExtendedEventLinkageInfo> {
    if bytes.is_empty() {
        return Err(Error::InvalidDescriptor {
            tag: TAG,
            reason: "extended event linkage info needs at least loop_length byte",
        });
    }
    let loop_length = bytes[0] as usize;
    let loop_end = 1 + loop_length;
    need_in(bytes, loop_end, "extended event linkage info loop")?;
    let mut entries = Vec::new();
    let mut pos = 1;
    let read_u16 = |p: &mut usize| -> Result<u16> {
        if *p + U16_LEN > loop_end {
            return Err(Error::InvalidDescriptor {
                tag: TAG,
                reason: "extended event linkage entry truncated (need u16)",
            });
        }
        let (b, _) =
            bytes[*p..]
                .split_first_chunk::<U16_LEN>()
                .ok_or(Error::InvalidDescriptor {
                    tag: TAG,
                    reason: "extended event linkage entry truncated (need u16)",
                })?;
        let v = u16::from_be_bytes(*b);
        *p += U16_LEN;
        Ok(v)
    };
    while pos < loop_end {
        let target_event_id = read_u16(&mut pos)?;
        if pos >= loop_end {
            return Err(Error::InvalidDescriptor {
                tag: TAG,
                reason: "extended event linkage entry truncated (need flags byte)",
            });
        }
        let fb = bytes[pos];
        pos += 1;
        let target_listed = (fb & EXT_TARGET_LISTED_MASK) != 0;
        let event_simulcast = (fb & EXT_EVENT_SIMULCAST_MASK) != 0;
        let link_type = LinkType::from_u8((fb & EXT_LINK_TYPE_MASK) >> EXT_LINK_TYPE_SHIFT);
        let target_id_type =
            TargetIdType::from_u8((fb & EXT_TARGET_ID_TYPE_MASK) >> EXT_TARGET_ID_TYPE_SHIFT);
        let original_network_id_flag = (fb & EXT_ONID_FLAG_MASK) != 0;
        let service_id_flag = (fb & EXT_SID_FLAG_MASK) != 0;

        let target_id = if target_id_type == TargetIdType::UseUserDefinedId {
            let user_defined_id = read_u16(&mut pos)?;
            TargetId::UserDefined {
                user_defined_id,
                original_network_id_flag,
                service_id_flag,
            }
        } else {
            let target_transport_stream_id =
                if target_id_type == TargetIdType::UseTargetTransportStreamId {
                    Some(read_u16(&mut pos)?)
                } else {
                    None
                };
            let target_original_network_id = if original_network_id_flag {
                Some(read_u16(&mut pos)?)
            } else {
                None
            };
            let target_service_id = if service_id_flag {
                Some(read_u16(&mut pos)?)
            } else {
                None
            };
            TargetId::Dvb {
                target_id_type,
                target_transport_stream_id,
                target_original_network_id,
                target_service_id,
            }
        };
        entries.push(ExtendedEventLinkageEntry {
            target_event_id,
            target_listed,
            event_simulcast,
            link_type,
            target_id,
        });
    }
    Ok(ExtendedEventLinkageInfo { entries })
}

/// Linkage Descriptor.
///
/// The JSON form carries `linkage_data` as parsed and, for the
/// `linkage_type` values a companion standard or a user defines, the reading
/// of [`Self::typed_data`] beside it as `typed_data`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "yoke", derive(yoke::Yokeable))]
pub struct LinkageDescriptor<'a> {
    /// transport_stream_id of the linked-to TS.
    pub transport_stream_id: u16,
    /// original_network_id of the linked-to TS.
    pub original_network_id: u16,
    /// service_id of the linked-to service (0 if linkage is at the network or
    /// bouquet level).
    pub service_id: u16,
    /// linkage_type (Table 60).
    pub linkage_type: LinkageType,
    /// Linkage-type-conditional inner structure.
    pub linkage_data: LinkageData<'a>,
    /// Trailing `private_data_byte` run — bytes after the conditional block
    /// (if any). Empty when the conditional block owns the whole tail.
    pub private_data: &'a [u8],
}

/// Fields of the JSON form of [`LinkageDescriptor`].
#[cfg(feature = "serde")]
const LINKAGE_JSON_FIELDS: usize = 7;

const LINKAGE_TYPES_WITH_OTHER: &[u8] = &[0x09, 0x0A, 0x0B, 0x0C, 0x20, 0x21];

impl<'a> LinkageDescriptor<'a> {
    /// The bytes that depend on `linkage_type`, typed.
    ///
    /// The tail of `linkage_type` 0x09..=0x0C, 0x20 and 0x21 is read per its
    /// companion standard, or returned as [`LinkageData::Unparsed`] when it
    /// does not follow it and [`LinkageData::None`] when it is empty; a tail no
    /// standard defines is [`LinkageData::UserDefined`]. Data that is already typed is returned as
    /// it is.
    #[must_use]
    pub fn typed_data(&self) -> LinkageData<'a> {
        let Some(bytes) = self.linkage_data.uninterpreted_tail() else {
            return self.linkage_data.clone();
        };
        let typed = match self.linkage_type {
            LinkageType::SsuService => SsuLinkage::parse(bytes).map(LinkageData::SsuService),
            LinkageType::TsContainingSsuBatOrNit => {
                SsuScanLinkage::parse(bytes).map(LinkageData::SsuScan)
            }
            LinkageType::IpMacNotificationService => {
                IpMacLinkage::parse(bytes).map(LinkageData::IpMacNotification)
            }
            LinkageType::TsContainingIntBatOrNit => {
                IpMacScanLinkage::parse(bytes).map(LinkageData::IpMacScan)
            }
            LinkageType::DownloadableFontInfoLinkage => {
                FontLinkage::parse(bytes).map(LinkageData::DownloadableFonts)
            }
            LinkageType::NativeIpBootstrapMpeStream => {
                NativeIpLinkage::parse(bytes).map(LinkageData::NativeIpBootstrap)
            }
            _ => return LinkageData::UserDefined(bytes),
        };
        if bytes.is_empty() {
            return LinkageData::None;
        }
        typed.unwrap_or_else(|error| LinkageData::Unparsed { bytes, error })
    }
}

#[cfg(feature = "serde")]
impl serde::Serialize for LinkageDescriptor<'_> {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> core::result::Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut st = serializer.serialize_struct("LinkageDescriptor", LINKAGE_JSON_FIELDS)?;
        st.serialize_field("transport_stream_id", &self.transport_stream_id)?;
        st.serialize_field("original_network_id", &self.original_network_id)?;
        st.serialize_field("service_id", &self.service_id)?;
        st.serialize_field("linkage_type", &self.linkage_type)?;
        st.serialize_field("linkage_data", &self.linkage_data)?;
        if self.linkage_data.uninterpreted_tail().is_some() {
            st.serialize_field("typed_data", &self.typed_data())?;
        } else {
            st.skip_field("typed_data")?;
        }
        st.serialize_field("private_data", &self.private_data)?;
        st.end()
    }
}

impl<'a> Parse<'a> for LinkageDescriptor<'a> {
    type Error = crate::error::Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = descriptor_body(
            bytes,
            TAG,
            "LinkageDescriptor",
            "unexpected tag for linkage_descriptor",
        )?;
        let (fixed, tail) =
            body.split_first_chunk::<FIXED_FIELDS_LEN>()
                .ok_or(Error::InvalidDescriptor {
                    tag: TAG,
                    reason: "linkage_descriptor body shorter than minimum 7 bytes",
                })?;
        let transport_stream_id = u16::from_be_bytes([fixed[0], fixed[1]]);
        let original_network_id =
            crate::wire::be_u16(fixed, ORIGINAL_NETWORK_ID_OFFSET, "original_network_id")?;
        let service_id = crate::wire::be_u16(fixed, SERVICE_ID_OFFSET, "service_id")?;
        let linkage_type_raw = fixed[LINKAGE_TYPE_OFFSET];
        let linkage_type = LinkageType::from_u8(linkage_type_raw);
        let tail_len = tail.len();

        let (linkage_data, private_data) = match linkage_type_raw {
            0x08 => {
                let info = parse_mobile_handover(tail, tail_len)?;
                let consumed = info.serialized_len();
                (LinkageData::MobileHandOver(info), &tail[consumed..])
            }
            0x0D => {
                let info = parse_event_linkage(tail)?;
                let consumed = EventLinkageInfo::SERIALIZED_LEN;
                (LinkageData::EventLinkage(info), &tail[consumed..])
            }
            0x0E..=0x1F => {
                let info = parse_extended_event_linkage(tail)?;
                let consumed = info.serialized_len();
                (LinkageData::ExtendedEventLinkage(info), &tail[consumed..])
            }
            lt if LINKAGE_TYPES_WITH_OTHER.contains(&lt)
                || (LINKAGE_TYPE_PRIVATE_FIRST..=LINKAGE_TYPE_PRIVATE_LAST).contains(&lt) =>
            {
                (LinkageData::uninterpreted(tail), &[] as &[u8])
            }
            _ => (LinkageData::None, tail),
        };
        Ok(Self {
            transport_stream_id,
            original_network_id,
            service_id,
            linkage_type,
            linkage_data,
            private_data,
        })
    }
}

impl Serialize for LinkageDescriptor<'_> {
    type Error = crate::error::Error;
    fn serialized_len(&self) -> usize {
        HEADER_LEN + FIXED_FIELDS_LEN + self.linkage_data.serialized_len() + self.private_data.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "LinkageDescriptor")?;
        crate::descriptors::write_descriptor_header(buf, TAG, len - HEADER_LEN)?;
        let bs = HEADER_LEN;
        buf[bs..bs + ORIGINAL_NETWORK_ID_OFFSET]
            .copy_from_slice(&self.transport_stream_id.to_be_bytes());
        buf[bs + ORIGINAL_NETWORK_ID_OFFSET..bs + SERVICE_ID_OFFSET]
            .copy_from_slice(&self.original_network_id.to_be_bytes());
        buf[bs + SERVICE_ID_OFFSET..bs + LINKAGE_TYPE_OFFSET]
            .copy_from_slice(&self.service_id.to_be_bytes());
        buf[bs + LINKAGE_TYPE_OFFSET] = self.linkage_type.to_u8();
        let ld_start = bs + FIXED_FIELDS_LEN;
        let ld_written = self.linkage_data.serialize_into(&mut buf[ld_start..])?;
        let pd_start = ld_start + ld_written;
        if !self.private_data.is_empty() {
            buf[pd_start..pd_start + self.private_data.len()].copy_from_slice(self.private_data);
        }
        Ok(len)
    }
}
impl<'a> crate::traits::DescriptorDef<'a> for LinkageDescriptor<'a> {
    const TAG: u8 = TAG;
    const NAME: &'static str = "LINKAGE";
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn parse_extracts_tsid_onid_sid() {
        let bytes = [
            TAG, 0x09, 0x00, 0x01, 0x00, 0x02, 0x00, 0x03, 0x05, 0xAA, 0xBB,
        ];
        let d = LinkageDescriptor::parse(&bytes).unwrap();
        assert_eq!(d.transport_stream_id, 0x0001);
        assert_eq!(d.original_network_id, 0x0002);
        assert_eq!(d.service_id, 0x0003);
    }

    #[test]
    fn parse_extracts_linkage_type() {
        let bytes = [TAG, 0x07, 0x00, 0x01, 0x00, 0x02, 0x00, 0x03, 0x06];
        let d = LinkageDescriptor::parse(&bytes).unwrap();
        assert_eq!(d.linkage_type, LinkageType::DataBroadcastService);
    }

    #[test]
    fn parse_none_type_preserves_private_data() {
        let bytes = [
            TAG, 0x0A, 0x00, 0x01, 0x00, 0x02, 0x00, 0x03, 0x05, 0xAA, 0xBB, 0xCC,
        ];
        let d = LinkageDescriptor::parse(&bytes).unwrap();
        assert!(matches!(d.linkage_data, LinkageData::None));
        assert_eq!(d.private_data, &[0xAA, 0xBB, 0xCC]);
    }

    #[test]
    fn parse_accepts_empty_private_data() {
        let bytes = [TAG, 0x07, 0x00, 0x01, 0x00, 0x02, 0x00, 0x03, 0x05];
        let d = LinkageDescriptor::parse(&bytes).unwrap();
        assert!(d.private_data.is_empty());
    }

    #[test]
    fn parse_mobile_handover_with_initial_sid() {
        let bytes = [
            TAG, 0x0E, // length 14 = 7 fixed + 5 handover + 2 priv
            0x00, 0x01, // ts_id
            0x00, 0x02, // onid
            0x00, 0x03, // sid
            0x08, // linkage_type = mobile hand-over
            0x12, // hand_over_type=1, rfu=110, origin_type=0 (NIT)
            0x00, 0x10, // network_id
            0x00, 0x20, // initial_service_id
            0xDE, 0xAD, // private_data
        ];
        let d = LinkageDescriptor::parse(&bytes).unwrap();
        assert_eq!(d.linkage_type, LinkageType::MobileHandOver);
        match &d.linkage_data {
            LinkageData::MobileHandOver(m) => {
                assert_eq!(
                    m.hand_over_type,
                    HandOverType::DvbIdenticalNeighbouringCountry
                );
                assert!(!m.origin_type);
                assert_eq!(m.network_id, Some(0x0010));
                assert_eq!(m.initial_service_id, Some(0x0020));
            }
            other => panic!("expected MobileHandOver, got {other:?}"),
        }
        assert_eq!(d.private_data, &[0xDE, 0xAD]);
    }

    #[test]
    fn parse_mobile_handover_sdt_no_initial_sid() {
        let bytes = [
            TAG, 0x0C, // length 12 = 7 fixed + 3 handover + 2 priv
            0x00, 0x01, // ts_id
            0x00, 0x02, // onid
            0x00, 0x03, // sid
            0x08, // linkage_type = mobile hand-over
            0x2F, // hand_over_type=2, rfu=111, origin_type=1 (SDT)
            0x00, 0x10, // network_id
            0xCA, 0xFE, // private_data
        ];
        let d = LinkageDescriptor::parse(&bytes).unwrap();
        match &d.linkage_data {
            LinkageData::MobileHandOver(m) => {
                assert_eq!(m.hand_over_type, HandOverType::DvbLocalVariation);
                assert!(m.origin_type);
                assert_eq!(m.network_id, Some(0x0010));
                assert_eq!(m.initial_service_id, None);
            }
            other => panic!("expected MobileHandOver, got {other:?}"),
        }
        assert_eq!(d.private_data, &[0xCA, 0xFE]);
    }

    #[test]
    fn parse_event_linkage() {
        let bytes = [
            TAG, 0x0C, // length 12 = 7 fixed + 3 event + 2 priv
            0x00, 0x01, // ts_id
            0x00, 0x02, // onid
            0x00, 0x03, // sid
            0x0D, // linkage_type = event linkage
            0xAB, 0xCD, // target_event_id
            0xC0, // target_listed=1, event_simulcast=1, rfu=000000
            0xBE, 0xEF, // private_data
        ];
        let d = LinkageDescriptor::parse(&bytes).unwrap();
        match &d.linkage_data {
            LinkageData::EventLinkage(e) => {
                assert_eq!(e.target_event_id, 0xABCD);
                assert!(e.target_listed);
                assert!(e.event_simulcast);
            }
            other => panic!("expected EventLinkage, got {other:?}"),
        }
        assert_eq!(d.private_data, &[0xBE, 0xEF]);
    }

    #[test]
    fn parse_extended_event_linkage_user_defined() {
        let bytes = [
            TAG, 0x0E, // length 14 = 7 fixed + 6 ext + 1 priv
            0x00, 0x01, // ts_id
            0x00, 0x02, // onid
            0x00, 0x03, // sid
            0x0E, // linkage_type = extended event linkage
            0x05, // loop_length = 5
            0x12, 0x34, // target_event_id
            0xCC, // target_listed=1, event_simulcast=1, link_type=0, target_id_type=3, flags=0
            0x56, 0x78, // user_defined_id
            0xCC, // private_data
        ];
        let d = LinkageDescriptor::parse(&bytes).unwrap();
        match &d.linkage_data {
            LinkageData::ExtendedEventLinkage(x) => {
                assert_eq!(x.entries.len(), 1);
                let e = &x.entries[0];
                assert_eq!(e.target_event_id, 0x1234);
                assert!(e.target_listed);
                assert!(e.event_simulcast);
                assert_eq!(e.link_type, LinkType::SdOrUhd);
                assert_eq!(e.target_id.target_id_type(), TargetIdType::UseUserDefinedId);
                assert_eq!(e.target_id, TargetId::user_defined(0x5678));
            }
            other => panic!("expected ExtendedEventLinkage, got {other:?}"),
        }
        assert_eq!(d.private_data, &[0xCC]);
    }

    #[test]
    fn parse_extended_event_linkage_dvb_target() {
        let bytes = [
            TAG, 0x0F, // length 15 = 7 fixed + 8 ext
            0x00, 0x01, // ts_id
            0x00, 0x02, // onid
            0x00, 0x03, // sid
            0x0F, // linkage_type
            0x07, // loop_length = 7
            0xAA, 0xBB, // target_event_id
            0x26, // target_listed=0, event_simulcast=0, link_type=2, target_id_type=1, onid_flag=1, sid_flag=0
            0x00, 0x11, // target_transport_stream_id (target_id_type=1)
            0x00, 0x22, // target_original_network_id (onid_flag=1)
        ];
        let d = LinkageDescriptor::parse(&bytes).unwrap();
        match &d.linkage_data {
            LinkageData::ExtendedEventLinkage(x) => {
                assert_eq!(x.entries.len(), 1);
                let e = &x.entries[0];
                assert_eq!(
                    e.target_id.target_id_type(),
                    TargetIdType::UseTargetTransportStreamId
                );
                assert!(e.target_id.target_original_network_id().is_some());
                assert!(e.target_id.target_service_id().is_none());
                assert_eq!(
                    e.target_id,
                    TargetId::Dvb {
                        target_id_type: TargetIdType::UseTargetTransportStreamId,
                        target_transport_stream_id: Some(0x0011),
                        target_original_network_id: Some(0x0022),
                        target_service_id: None,
                    }
                );
            }
            other => panic!("expected ExtendedEventLinkage, got {other:?}"),
        }
        assert_eq!(d.private_data, &[] as &[u8]);
    }

    #[test]
    fn parse_other_type_captures_raw_tail() {
        let bytes = [
            TAG, 0x0A, // length 10
            0x00, 0x01, // ts_id
            0x00, 0x02, // onid
            0x00, 0x03, // sid
            0x0B, // linkage_type = IP/MAC notification (EN 301 192)
            0xAA, 0xBB, 0xCC, // raw tail
        ];
        let d = LinkageDescriptor::parse(&bytes).unwrap();
        assert_eq!(
            d.linkage_data.uninterpreted_tail(),
            Some(&[0xAA, 0xBB, 0xCC][..])
        );
        assert!(d.private_data.is_empty());
    }

    #[test]
    fn parse_user_defined_type_is_other() {
        let bytes = [
            TAG, 0x09, // length 9
            0x00, 0x01, // ts_id
            0x00, 0x02, // onid
            0x00, 0x03, // sid
            0x90, // user-defined linkage_type
            0xFF, 0xFE, // raw tail
        ];
        let d = LinkageDescriptor::parse(&bytes).unwrap();
        assert_eq!(d.linkage_data.uninterpreted_tail(), Some(&[0xFF, 0xFE][..]));
        assert_eq!(d.typed_data(), LinkageData::UserDefined(&[0xFF, 0xFE]));
    }

    #[test]
    fn parse_rejects_wrong_tag() {
        let err = LinkageDescriptor::parse(&[0x4B, 0x07, 0x00, 0x01, 0x00, 0x02, 0x00, 0x03, 0x05])
            .unwrap_err();
        assert!(matches!(err, Error::InvalidDescriptor { tag: 0x4B, .. }));
    }

    #[test]
    fn parse_rejects_body_shorter_than_seven() {
        let bytes = [TAG, 0x05, 0x00, 0x01, 0x00, 0x02, 0x00];
        let err = LinkageDescriptor::parse(&bytes).unwrap_err();
        assert!(matches!(err, Error::InvalidDescriptor { tag: TAG, .. }));
    }

    #[test]
    fn parse_rejects_truncated_buffer() {
        let err = LinkageDescriptor::parse(&[TAG]).unwrap_err();
        assert!(matches!(err, Error::BufferTooShort(..)));
    }

    #[test]
    fn parse_rejects_truncated_mobile_handover() {
        let bytes = [
            TAG, 0x08, // length 8
            0x00, 0x01, 0x00, 0x02, 0x00, 0x03, 0x08, // linkage_type = mobile hand-over
            0x10, // flags byte (origin_type=0, needs initial_service_id)
            0x00, 0x10, // network_id
        ];
        let err = LinkageDescriptor::parse(&bytes).unwrap_err();
        assert!(
            matches!(err, Error::InvalidDescriptor { .. }),
            "expected InvalidDescriptor for truncated mobile hand-over, got {err:?}"
        );
    }

    #[test]
    fn serialize_round_trip_no_linkage_data() {
        let d = LinkageDescriptor {
            transport_stream_id: 0x1234,
            original_network_id: 0x5678,
            service_id: 0xABCD,
            linkage_type: LinkageType::EpgService,
            linkage_data: LinkageData::None,
            private_data: &[],
        };
        let mut buf = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut buf).unwrap();
        let re = LinkageDescriptor::parse(&buf).unwrap();
        assert_eq!(d, re);
    }

    #[test]
    fn serialize_round_trip_with_private_data() {
        let d = LinkageDescriptor {
            transport_stream_id: 0x0001,
            original_network_id: 0x0002,
            service_id: 0x0003,
            linkage_type: LinkageType::ServiceReplacementService,
            linkage_data: LinkageData::None,
            private_data: &[0xDE, 0xAD, 0xBE, 0xEF],
        };
        let mut buf = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut buf).unwrap();
        let re = LinkageDescriptor::parse(&buf).unwrap();
        assert_eq!(d, re);
    }

    #[test]
    fn serialize_round_trip_mobile_handover() {
        let d = LinkageDescriptor {
            transport_stream_id: 0x0001,
            original_network_id: 0x0002,
            service_id: 0x0003,
            linkage_type: LinkageType::MobileHandOver,
            linkage_data: LinkageData::MobileHandOver(MobileHandOverInfo::new(
                HandOverType::DvbAssociatedService,
                false,
                Some(0x0044),
                Some(0x0055),
            )),
            private_data: &[0xFF],
        };
        let mut buf = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut buf).unwrap();
        let re = LinkageDescriptor::parse(&buf).unwrap();
        assert_eq!(d, re);
    }

    #[test]
    fn serialize_round_trip_event_linkage() {
        let d = LinkageDescriptor {
            transport_stream_id: 0x0001,
            original_network_id: 0x0002,
            service_id: 0x0003,
            linkage_type: LinkageType::EventLinkage,
            linkage_data: LinkageData::EventLinkage(EventLinkageInfo::new(0x1234, true, false)),
            private_data: &[],
        };
        let mut buf = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut buf).unwrap();
        let re = LinkageDescriptor::parse(&buf).unwrap();
        assert_eq!(d, re);
    }

    #[test]
    fn serialize_round_trip_extended_event_linkage() {
        let d = LinkageDescriptor {
            transport_stream_id: 0x0001,
            original_network_id: 0x0002,
            service_id: 0x0003,
            linkage_type: LinkageType::ExtendedEventLinkage(0x0E),
            linkage_data: LinkageData::ExtendedEventLinkage(ExtendedEventLinkageInfo {
                entries: vec![ExtendedEventLinkageEntry {
                    target_event_id: 0xAAAA,
                    target_listed: true,
                    event_simulcast: true,
                    link_type: LinkType::HdOrServiceFrameCompatible,
                    target_id: TargetId::Dvb {
                        target_id_type: TargetIdType::UseTargetTransportStreamId,
                        target_transport_stream_id: Some(0x1111),
                        target_original_network_id: Some(0x2222),
                        target_service_id: Some(0x3333),
                    },
                }],
            }),
            private_data: &[0xCC],
        };
        let mut buf = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut buf).unwrap();
        let re = LinkageDescriptor::parse(&buf).unwrap();
        assert_eq!(d, re);
    }

    #[test]
    fn serialize_round_trip_other() {
        let raw = [0xAA, 0xBB, 0xCC];
        let d = LinkageDescriptor {
            transport_stream_id: 0x0001,
            original_network_id: 0x0002,
            service_id: 0x0003,
            linkage_type: LinkageType::IpMacNotificationService,
            linkage_data: LinkageData::uninterpreted(&raw),
            private_data: &[],
        };
        let mut buf = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut buf).unwrap();
        let re = LinkageDescriptor::parse(&buf).unwrap();
        assert_eq!(d, re);
    }

    #[test]
    fn serialize_reserved_bits_are_set() {
        let d = LinkageDescriptor {
            transport_stream_id: 0x0001,
            original_network_id: 0x0002,
            service_id: 0x0003,
            linkage_type: LinkageType::EventLinkage,
            linkage_data: LinkageData::EventLinkage(EventLinkageInfo::new(0x0000, false, false)),
            private_data: &[],
        };
        let mut buf = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut buf).unwrap();
        assert_eq!(buf[11] & RESERVED_EVENT_MASK, RESERVED_EVENT_MASK);

        let d2 = LinkageDescriptor {
            transport_stream_id: 0x0001,
            original_network_id: 0x0002,
            service_id: 0x0003,
            linkage_type: LinkageType::MobileHandOver,
            linkage_data: LinkageData::MobileHandOver(MobileHandOverInfo::new(
                HandOverType::Reserved(0),
                true,
                None,
                None,
            )),
            private_data: &[],
        };
        let mut buf2 = vec![0u8; d2.serialized_len()];
        d2.serialize_into(&mut buf2).unwrap();
        assert_eq!(buf2[9] & RESERVED_HANDOVER_MASK, RESERVED_HANDOVER_MASK);
    }

    /// Every reserved region of the two hand-over/event sub-structs round-trips
    /// for all values (3-bit and 6-bit); non-default values are preserved.
    #[test]
    fn reserved_preserved_handover_and_event() {
        for r in 0u8..=7 {
            for origin in [0u8, 1] {
                // hand_over_type=4 (no network_id); origin 0 -> initial_service_id
                let flags = (4 << 4) | (r << 1) | origin;
                let mut bytes = vec![TAG, 0, 0, 1, 0, 2, 0, 3, 0x08, flags];
                if origin == 0 {
                    bytes.extend_from_slice(&[0x00, 0x20]);
                }
                bytes[1] = (bytes.len() - 2) as u8;
                let d = LinkageDescriptor::parse(&bytes).unwrap();
                match &d.linkage_data {
                    LinkageData::MobileHandOver(m) => {
                        assert_eq!(m.reserved_future_use.get(), u64::from(r))
                    }
                    other => panic!("expected MobileHandOver, got {other:?}"),
                }
                let mut buf = vec![0u8; d.serialized_len()];
                d.serialize_into(&mut buf).unwrap();
                assert_eq!(buf, bytes);
            }
        }
        for r in 0u8..=0x3F {
            for hi in [0u8, 0x40, 0x80, 0xC0] {
                let bytes = [TAG, 10, 0, 1, 0, 2, 0, 3, 0x0D, 0xAB, 0xCD, hi | r];
                let d = LinkageDescriptor::parse(&bytes).unwrap();
                match &d.linkage_data {
                    LinkageData::EventLinkage(e) => {
                        assert_eq!(e.reserved_future_use.get(), u64::from(r))
                    }
                    other => panic!("expected EventLinkage, got {other:?}"),
                }
                let mut buf = vec![0u8; d.serialized_len()];
                d.serialize_into(&mut buf).unwrap();
                assert_eq!(buf, bytes);
            }
        }
    }

    #[test]
    fn default_is_spec_value() {
        let m = MobileHandOverInfo::new(HandOverType::Reserved(0), true, None, None);
        let mut b = [0u8; 1];
        m.serialize_into(&mut b).unwrap();
        assert_eq!(b[0], 0x0F);
        let e = EventLinkageInfo::new(0, false, false);
        let mut b = [0u8; 3];
        e.serialize_into(&mut b).unwrap();
        assert_eq!(b, [0, 0, 0x3F]);
    }

    #[test]
    fn parse_mobile_handover_type4_no_network_id() {
        let bytes = [
            TAG, 0x0A, // length 10 = 7 fixed + flags(1) + initial_sid(2)
            0x00, 0x01, // ts_id
            0x00, 0x02, // onid
            0x00, 0x03, // sid
            0x08, // linkage_type = mobile hand-over
            0x4E, // hand_over_type=4, rfu=111, origin_type=0 (NIT)
            0x00, 0x20, // initial_service_id
        ];
        let d = LinkageDescriptor::parse(&bytes).unwrap();
        match &d.linkage_data {
            LinkageData::MobileHandOver(m) => {
                assert_eq!(m.hand_over_type, HandOverType::Reserved(4));
                assert!(!m.origin_type);
                assert_eq!(m.network_id, None);
                assert_eq!(m.initial_service_id, Some(0x0020));
            }
            other => panic!("expected MobileHandOver, got {other:?}"),
        }
    }

    #[test]
    fn parse_mobile_handover_type1_network_id_present() {
        let bytes = [
            TAG, 0x0C, // length 12 = 7 fixed + 3 handover + 2 priv
            0x00, 0x01, // ts_id
            0x00, 0x02, // onid
            0x00, 0x03, // sid
            0x08, // linkage_type = mobile hand-over
            0x1F, // hand_over_type=1, rfu=111, origin_type=1 (SDT)
            0x00, 0x10, // network_id
            0xCA, 0xFE, // private_data
        ];
        let d = LinkageDescriptor::parse(&bytes).unwrap();
        match &d.linkage_data {
            LinkageData::MobileHandOver(m) => {
                assert_eq!(
                    m.hand_over_type,
                    HandOverType::DvbIdenticalNeighbouringCountry
                );
                assert!(m.origin_type);
                assert_eq!(m.network_id, Some(0x0010));
                assert_eq!(m.initial_service_id, None);
            }
            other => panic!("expected MobileHandOver, got {other:?}"),
        }
        assert_eq!(d.private_data, &[0xCA, 0xFE]);
    }

    #[test]
    fn parse_mobile_handover_exact_three_byte_tail() {
        let bytes = [
            TAG, 0x0A, // length 10 = 7 fixed + 3 hand-over, no private data
            0x00, 0x01, // ts_id
            0x00, 0x02, // onid
            0x00, 0x03, // sid
            0x08, // linkage_type = mobile hand-over
            0x1F, // hand_over_type=1, rfu=111, origin_type=1 (SDT)
            0x00, 0x10, // network_id
        ];
        let d = LinkageDescriptor::parse(&bytes).unwrap();
        match &d.linkage_data {
            LinkageData::MobileHandOver(m) => {
                assert_eq!(m.network_id, Some(0x0010));
                assert_eq!(m.initial_service_id, None);
            }
            other => panic!("expected MobileHandOver, got {other:?}"),
        }
        assert!(d.private_data.is_empty());
        let mut buf = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut buf).unwrap();
        assert_eq!(buf, bytes);
    }

    #[test]
    fn parse_mobile_handover_exact_five_byte_tail() {
        let bytes = [
            TAG, 0x0C, // length 12 = 7 fixed + 5 hand-over, no private data
            0x00, 0x01, // ts_id
            0x00, 0x02, // onid
            0x00, 0x03, // sid
            0x08, // linkage_type = mobile hand-over
            0x1E, // hand_over_type=1, rfu=111, origin_type=0 (NIT)
            0x00, 0x10, // network_id
            0x00, 0x20, // initial_service_id
        ];
        let d = LinkageDescriptor::parse(&bytes).unwrap();
        match &d.linkage_data {
            LinkageData::MobileHandOver(m) => {
                assert_eq!(m.network_id, Some(0x0010));
                assert_eq!(m.initial_service_id, Some(0x0020));
            }
            other => panic!("expected MobileHandOver, got {other:?}"),
        }
        assert!(d.private_data.is_empty());
        let mut buf = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut buf).unwrap();
        assert_eq!(buf, bytes);
    }

    #[test]
    fn linkage_type_full_range_round_trip() {
        for b in 0..=0xFF_u8 {
            let lt = LinkageType::from_u8(b);
            assert_eq!(lt.to_u8(), b, "round-trip failed for byte 0x{b:02X}");
        }
    }

    #[test]
    fn hand_over_type_full_range_round_trip() {
        for b in 0..=0xFF_u8 {
            let ht = HandOverType::from_u8(b);
            assert_eq!(ht.to_u8(), b, "round-trip failed for byte 0x{b:02X}");
        }
    }

    #[test]
    fn link_type_full_range_round_trip() {
        for b in 0..=0xFF_u8 {
            let lt = LinkType::from_u8(b);
            assert_eq!(lt.to_u8(), b, "round-trip failed for byte 0x{b:02X}");
        }
    }

    #[test]
    fn target_id_type_full_range_round_trip() {
        for b in 0..=0xFF_u8 {
            let tt = TargetIdType::from_u8(b);
            assert_eq!(tt.to_u8(), b, "round-trip failed for byte 0x{b:02X}");
        }
    }
    #[test]
    fn extended_event_linkage_flags_cannot_contradict_target_id() {
        // r03-W5: the onid/sid flag bits used to be stored booleans, so a
        // hand-built entry could set `service_id_flag = true` with no
        // `target_service_id` and serialize a flag with no bytes; re-parsing
        // then misframed the loop. The flags are now *derived* from the
        // `TargetId`, so serialize and the flags can never disagree.
        let entry = ExtendedEventLinkageEntry {
            target_event_id: 0xAAAA,
            target_listed: false,
            event_simulcast: false,
            link_type: LinkType::SdOrUhd,
            target_id: TargetId::Dvb {
                target_id_type: TargetIdType::UseTransportStreamId,
                target_transport_stream_id: None,
                target_original_network_id: Some(0x2222),
                target_service_id: None,
            },
        };
        let d = LinkageDescriptor {
            transport_stream_id: 1,
            original_network_id: 2,
            service_id: 3,
            linkage_type: LinkageType::ExtendedEventLinkage(0x0E),
            linkage_data: LinkageData::ExtendedEventLinkage(ExtendedEventLinkageInfo {
                entries: alloc::vec![entry],
            }),
            private_data: &[],
        };
        let mut buf = alloc::vec![0u8; d.serialized_len()];
        d.serialize_into(&mut buf).unwrap();
        // Flags byte: link_type=2 << 4, target_id_type=0, onid_flag=1,
        // sid_flag=0 -> exactly one conditional u16 on the wire.
        let flags = buf[HEADER_LEN + 1 + 2 + 3];
        assert_eq!(flags & EXT_ONID_FLAG_MASK, EXT_ONID_FLAG_MASK);
        assert_eq!(flags & EXT_SID_FLAG_MASK, 0);
        let re = LinkageDescriptor::parse(&buf).unwrap();
        assert_eq!(d, re);
    }
}
