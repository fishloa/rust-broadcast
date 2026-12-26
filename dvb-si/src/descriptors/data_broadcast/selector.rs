//! The `selector_byte` run of a `data_broadcast_descriptor` (tag 0x64), typed
//! by `data_broadcast_id`.
//!
//! | `data_broadcast_id` | Type | Standard |
//! |---|---|---|
//! | 0x0005 | [`MultiprotocolEncapsulationInfo`] | ETSI EN 301 192 V1.7.1 §7.2.1, Tables 6-8 |
//! | 0x0006 | [`DataCarouselInfo`] | ETSI EN 301 192 V1.7.1 §10.3.1, Tables 60-61 |
//! | 0x0007 | [`ObjectCarouselInfo`] | ETSI EN 301 192 V1.7.1 §11.3.2, Table 63 |
//! | 0x0009 | [`HigherProtocolInfo`] | ETSI EN 301 192 V1.7.1 §12.2.1, Tables 66-67 |
//! | 0x00F2 | [`ApplicationPresence`] list | ETSI TS 102 809 V1.3.1 §5.3.9.1, Table 36 |
//! | 0x0123 | [`ApplicationPresence`] list | ETSI TS 102 796 V1.7.1 §7.2.6 (the TS 102 809 layout) |
//!
//! Every other id is [`Selector::Raw`]: 0x0001..=0x0004 carry no selector
//! (EN 301 192 §4.2.1, §5.2.1, §6.2.1), and TS 102 006 and EN 301 192 define
//! the selectors of 0x000A and 0x000B for the `data_broadcast_id_descriptor`
//! only.
//!
//! The 0x0005 selector is checked against a real capture. No capture carries
//! the others: they are built from the specification only.

use crate::descriptors::ait::application::ApplicationProfile;
use crate::descriptors::ait::application_name::ApplicationNameEntry;
use crate::descriptors::data_broadcast_id::{
    DATA_BROADCAST_ID_APPLICATION_PRESENCE, DATA_BROADCAST_ID_DATA_CAROUSEL,
    DATA_BROADCAST_ID_HBBTV, DATA_BROADCAST_ID_HIGHER_PROTOCOL, DATA_BROADCAST_ID_MPE,
    DATA_BROADCAST_ID_OBJECT_CAROUSEL,
};
use crate::error::{Error, Result};
use crate::tables::ait::ApplicationType;
use crate::text::{DvbText, LANG_CODE_LEN, LangCode};
use crate::wire::{U16_LEN, U32_LEN, sized_run};
use alloc::vec::Vec;
use broadcast_core::len::{fit_bits, fit_mask, fit_u8, need_out};
use broadcast_core::reserved::{FieldValue, ReservedOnes};
use broadcast_core::wire::{Reader, Writer};
use broadcast_core::{Parse, Serialize};

/// Width of a one-byte field.
const BYTE_LEN: usize = 1;
/// Width of `MAC_address_range` (3 bits).
pub const MAC_ADDRESS_RANGE_BITS: u32 = 3;
const MAC_ADDRESS_RANGE_SHIFT: u8 = 5;
const MAC_IP_MAPPING_MASK: u8 = 0x10;
const ALIGNMENT_MASK: u8 = 0x08;
/// Width of the `reserved` of `multiprotocol_encapsulation_info` (3 bits).
pub const MPE_RESERVED_BITS: u32 = 3;
/// Width of `carousel_type_id` (2 bits).
pub const CAROUSEL_TYPE_BITS: u32 = 2;
const CAROUSEL_TYPE_SHIFT: u8 = 6;
/// Width of the `reserved` after `carousel_type_id` (6 bits).
pub const CAROUSEL_RESERVED_BITS: u32 = 6;
/// Width of the `reserved` ahead of `leak_rate` (2 bits).
pub const LEAK_RATE_RESERVED_BITS: u32 = 2;
/// Width of `leak_rate` (22 bits).
const LEAK_RATE_BITS: u32 = 22;
const LEAK_RATE_MASK: u32 = 0x3F_FFFF;
/// Width of the `reserved` + `leak_rate` word, bytes.
const LEAK_RATE_WORD_LEN: usize = 3;
/// `leak_rate` unit, bytes per second.
const LEAK_RATE_UNIT: u32 = 50;
/// Width of `higher_protocol_id` (4 bits).
pub const HIGHER_PROTOCOL_BITS: u32 = 4;
const HIGHER_PROTOCOL_SHIFT: u8 = 4;
/// Width of the `reserved` after `higher_protocol_id` (4 bits).
pub const HIGHER_PROTOCOL_RESERVED_BITS: u32 = 4;
/// Width of the `reserved_future_use` ahead of `application_type` (1 bit).
pub const APPLICATION_TYPE_RESERVED_BITS: u32 = 1;
const APPLICATION_TYPE_MASK: u16 = 0x7FFF;
const APPLICATION_TYPE_RESERVED_SHIFT: u16 = 15;
/// Bytes of one application profile entry.
const PROFILE_LEN: usize = U16_LEN + BYTE_LEN + BYTE_LEN + BYTE_LEN;

/// `MAC_address_range`: the MAC address bytes that tell receivers apart —
/// EN 301 192 Table 7.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum MacAddressRange {
    /// 1: byte 6.
    Byte6,
    /// 2: bytes 6 and 5.
    Bytes6To5,
    /// 3: bytes 6 to 4.
    Bytes6To4,
    /// 4: bytes 6 to 3.
    Bytes6To3,
    /// 5: bytes 6 to 2.
    Bytes6To2,
    /// 6: bytes 6 to 1.
    Bytes6To1,
    /// 0 and 7: reserved, preserved verbatim.
    Reserved(FieldValue<MAC_ADDRESS_RANGE_BITS>),
}

impl MacAddressRange {
    /// Decode the low 3 bits of `v`; every value maps.
    #[must_use]
    pub fn from_u8(v: u8) -> Self {
        match FieldValue::<MAC_ADDRESS_RANGE_BITS>::from_bits(v).get() {
            1 => Self::Byte6,
            2 => Self::Bytes6To5,
            3 => Self::Bytes6To4,
            4 => Self::Bytes6To3,
            5 => Self::Bytes6To2,
            6 => Self::Bytes6To1,
            _ => Self::Reserved(FieldValue::from_bits(v)),
        }
    }

    /// The wire value.
    #[must_use]
    pub const fn to_u8(self) -> u8 {
        match self {
            Self::Byte6 => 1,
            Self::Bytes6To5 => 2,
            Self::Bytes6To4 => 3,
            Self::Bytes6To3 => 4,
            Self::Bytes6To2 => 5,
            Self::Bytes6To1 => 6,
            Self::Reserved(v) => v.get(),
        }
    }

    /// The spec token.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Byte6 => "6",
            Self::Bytes6To5 => "6, 5",
            Self::Bytes6To4 => "6, 5, 4",
            Self::Bytes6To3 => "6, 5, 4, 3",
            Self::Bytes6To2 => "6, 5, 4, 3, 2",
            Self::Bytes6To1 => "6, 5, 4, 3, 2, 1",
            Self::Reserved(_) => "reserved",
        }
    }
}
broadcast_core::impl_spec_display!(MacAddressRange, Reserved);

/// `alignment_indicator`: alignment of the `datagram_section` bytes to the
/// transport stream bytes — EN 301 192 Table 8.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum DatagramAlignment {
    /// 0: 8 bits (default).
    Bits8,
    /// 1: 32 bits.
    Bits32,
}

impl DatagramAlignment {
    /// The spec token.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Bits8 => "8",
            Self::Bits32 => "32",
        }
    }
}
broadcast_core::impl_spec_display!(DatagramAlignment);

/// `multiprotocol_encapsulation_info()` (`data_broadcast_id` 0x0005) —
/// EN 301 192 Table 6.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct MultiprotocolEncapsulationInfo<'a> {
    /// `MAC_address_range`.
    pub mac_address_range: MacAddressRange,
    /// `MAC_IP_mapping_flag`: multicast IP addresses map to MAC addresses per
    /// RFC 1112 and RFC 2464.
    pub mac_ip_mapping: bool,
    /// `alignment_indicator`.
    pub alignment: DatagramAlignment,
    /// `reserved` (3 bits, `111`), preserved verbatim.
    pub reserved: ReservedOnes<MPE_RESERVED_BITS>,
    /// `max_sections_per_datagram`.
    pub max_sections_per_datagram: u8,
    /// Bytes after the syntax, preserved verbatim.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub trailing: &'a [u8],
}

impl MultiprotocolEncapsulationInfo<'_> {
    /// Build with the reserved bits at ones and no trailing bytes.
    #[must_use]
    pub const fn new(
        mac_address_range: MacAddressRange,
        mac_ip_mapping: bool,
        alignment: DatagramAlignment,
        max_sections_per_datagram: u8,
    ) -> Self {
        Self {
            mac_address_range,
            mac_ip_mapping,
            alignment,
            reserved: ReservedOnes::<MPE_RESERVED_BITS>::FILL,
            max_sections_per_datagram,
            trailing: &[],
        }
    }
}

impl<'a> Parse<'a> for MultiprotocolEncapsulationInfo<'a> {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let mut r = Reader::new(bytes);
        let flags = r.u8("MAC_address_range")?;
        Ok(Self {
            mac_address_range: MacAddressRange::from_u8(flags >> MAC_ADDRESS_RANGE_SHIFT),
            mac_ip_mapping: flags & MAC_IP_MAPPING_MASK != 0,
            alignment: if flags & ALIGNMENT_MASK == 0 {
                DatagramAlignment::Bits8
            } else {
                DatagramAlignment::Bits32
            },
            reserved: ReservedOnes::from_bits(u64::from(flags)),
            max_sections_per_datagram: r.u8("max_sections_per_datagram")?,
            trailing: r.rest(),
        })
    }
}

impl Serialize for MultiprotocolEncapsulationInfo<'_> {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        BYTE_LEN + BYTE_LEN + self.trailing.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        need_out(buf, self.serialized_len(), "MultiprotocolEncapsulationInfo")?;
        let mut w = Writer::new(buf);
        let mapping = if self.mac_ip_mapping {
            MAC_IP_MAPPING_MASK
        } else {
            0
        };
        let alignment = match self.alignment {
            DatagramAlignment::Bits8 => 0,
            DatagramAlignment::Bits32 => ALIGNMENT_MASK,
        };
        w.u8(
            (fit_mask(
                self.mac_address_range.to_u8(),
                FieldValue::<MAC_ADDRESS_RANGE_BITS>::MASK,
                "MAC_address_range",
            )? << MAC_ADDRESS_RANGE_SHIFT)
                | mapping
                | alignment
                | self.reserved.get() as u8,
            "MAC_address_range",
        )?;
        w.u8(self.max_sections_per_datagram, "max_sections_per_datagram")?;
        w.bytes(self.trailing, "trailing")?;
        Ok(w.position())
    }
}

/// `carousel_type_id` — EN 301 192 Table 61.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum CarouselType {
    /// 1: one layer carousel.
    OneLayer,
    /// 2: two layer carousel.
    TwoLayer,
    /// 0 and 3: reserved, preserved verbatim.
    Reserved(FieldValue<CAROUSEL_TYPE_BITS>),
}

impl CarouselType {
    /// Decode the low 2 bits of `v`; every value maps.
    #[must_use]
    pub fn from_u8(v: u8) -> Self {
        match FieldValue::<CAROUSEL_TYPE_BITS>::from_bits(v).get() {
            1 => Self::OneLayer,
            2 => Self::TwoLayer,
            _ => Self::Reserved(FieldValue::from_bits(v)),
        }
    }

    /// The wire value.
    #[must_use]
    pub const fn to_u8(self) -> u8 {
        match self {
            Self::OneLayer => 1,
            Self::TwoLayer => 2,
            Self::Reserved(v) => v.get(),
        }
    }

    /// The spec token.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::OneLayer => "one layer carousel",
            Self::TwoLayer => "two layer carousel",
            Self::Reserved(_) => "reserved",
        }
    }
}
broadcast_core::impl_spec_display!(CarouselType, Reserved);

/// The acquisition parameters `data_carousel_info()` and
/// `object_carousel_info()` share — EN 301 192 Tables 60 and 63.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct CarouselParameters {
    /// `carousel_type_id`; an object carousel is always two-layer.
    pub carousel_type: CarouselType,
    /// `reserved` (6 bits, ones), preserved verbatim.
    pub reserved: ReservedOnes<CAROUSEL_RESERVED_BITS>,
    /// `transaction_id` of the top-level control message; `None` is the wire
    /// value 0xFFFFFFFF, any message is valid.
    pub transaction_id: Option<u32>,
    /// `time_out_value_DSI`, milliseconds; `None` is 0xFFFFFFFF, no
    /// recommended value.
    pub time_out_dsi_ms: Option<u32>,
    /// `time_out_value_DII`, milliseconds; `None` is 0xFFFFFFFF, no
    /// recommended value.
    pub time_out_dii_ms: Option<u32>,
    /// `reserved` (2 bits, ones) ahead of `leak_rate`, preserved verbatim.
    pub reserved_leak_rate: ReservedOnes<LEAK_RATE_RESERVED_BITS>,
    /// `leak_rate` (22 bits), in units of 50 bytes per second.
    pub leak_rate: u32,
}

impl CarouselParameters {
    const LEN: usize = BYTE_LEN + U32_LEN + U32_LEN + U32_LEN + LEAK_RATE_WORD_LEN;
    const UNSPECIFIED: u32 = u32::from_be_bytes([0xFF; U32_LEN]);

    /// Parameters with only the type and the leak rate given: any transaction,
    /// no recommended time-outs.
    #[must_use]
    pub const fn new(carousel_type: CarouselType, leak_rate: u32) -> Self {
        Self {
            carousel_type,
            reserved: ReservedOnes::<CAROUSEL_RESERVED_BITS>::FILL,
            transaction_id: None,
            time_out_dsi_ms: None,
            time_out_dii_ms: None,
            reserved_leak_rate: ReservedOnes::<LEAK_RATE_RESERVED_BITS>::FILL,
            leak_rate,
        }
    }

    /// The leak rate in bytes per second.
    #[must_use]
    pub const fn leak_rate_bytes_per_second(&self) -> u64 {
        self.leak_rate as u64 * LEAK_RATE_UNIT as u64
    }

    fn read(r: &mut Reader<'_>) -> Result<Self> {
        let known = |v: u32| (v != Self::UNSPECIFIED).then_some(v);
        let head = r.u8("carousel_type_id")?;
        let transaction_id = known(r.u32("transaction_id")?);
        let time_out_dsi_ms = known(r.u32("time_out_value_DSI")?);
        let time_out_dii_ms = known(r.u32("time_out_value_DII")?);
        let rate = r.u24("leak_rate")?;
        Ok(Self {
            carousel_type: CarouselType::from_u8(head >> CAROUSEL_TYPE_SHIFT),
            reserved: ReservedOnes::from_bits(u64::from(head)),
            transaction_id,
            time_out_dsi_ms,
            time_out_dii_ms,
            reserved_leak_rate: ReservedOnes::from_bits(u64::from(rate >> LEAK_RATE_BITS)),
            leak_rate: rate & LEAK_RATE_MASK,
        })
    }

    fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        let value = |v: Option<u32>| v.unwrap_or(Self::UNSPECIFIED);
        w.u8(
            (fit_mask(
                self.carousel_type.to_u8(),
                FieldValue::<CAROUSEL_TYPE_BITS>::MASK,
                "carousel_type_id",
            )? << CAROUSEL_TYPE_SHIFT)
                | self.reserved.get() as u8,
            "carousel_type_id",
        )?;
        w.u32(value(self.transaction_id), "transaction_id")?;
        w.u32(value(self.time_out_dsi_ms), "time_out_value_DSI")?;
        w.u32(value(self.time_out_dii_ms), "time_out_value_DII")?;
        let rate = fit_bits(u64::from(self.leak_rate), LEAK_RATE_BITS, "leak_rate")? as u32;
        w.u24::<Error>(
            ((self.reserved_leak_rate.get() as u32) << LEAK_RATE_BITS) | rate,
            "leak_rate",
        )
    }
}

/// `data_carousel_info()` (`data_broadcast_id` 0x0006) — EN 301 192 Table 60.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct DataCarouselInfo<'a> {
    /// The acquisition parameters.
    pub parameters: CarouselParameters,
    /// Bytes after the syntax, preserved verbatim.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub trailing: &'a [u8],
}

impl DataCarouselInfo<'_> {
    /// Build with no trailing bytes.
    #[must_use]
    pub const fn new(parameters: CarouselParameters) -> Self {
        Self {
            parameters,
            trailing: &[],
        }
    }
}

impl<'a> Parse<'a> for DataCarouselInfo<'a> {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let mut r = Reader::new(bytes);
        Ok(Self {
            parameters: CarouselParameters::read(&mut r)?,
            trailing: r.rest(),
        })
    }
}

impl Serialize for DataCarouselInfo<'_> {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        CarouselParameters::LEN + self.trailing.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        need_out(buf, self.serialized_len(), "DataCarouselInfo")?;
        let mut w = Writer::new(buf);
        self.parameters.write(&mut w)?;
        w.bytes(self.trailing, "trailing")?;
        Ok(w.position())
    }
}

/// The start-up object of an object carousel in one language.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ObjectName<'a> {
    /// `ISO_639_language_code`.
    pub language_code: LangCode,
    /// `object_name` (EN 300 468 Annex A text).
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub name: DvbText<'a>,
}

impl<'a> ObjectName<'a> {
    /// The object `name` for `language_code`.
    #[must_use]
    pub const fn new(language_code: LangCode, name: DvbText<'a>) -> Self {
        Self {
            language_code,
            name,
        }
    }
}

/// `object_carousel_info()` (`data_broadcast_id` 0x0007) — EN 301 192
/// Table 63.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ObjectCarouselInfo<'a> {
    /// The acquisition parameters.
    pub parameters: CarouselParameters,
    /// The object name loop, in wire order.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub object_names: Vec<ObjectName<'a>>,
}

impl<'a> ObjectCarouselInfo<'a> {
    /// Build from the parameters and the object name loop.
    #[must_use]
    pub const fn new(parameters: CarouselParameters, object_names: Vec<ObjectName<'a>>) -> Self {
        Self {
            parameters,
            object_names,
        }
    }
}

impl<'a> Parse<'a> for ObjectCarouselInfo<'a> {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let mut r = Reader::new(bytes);
        let parameters = CarouselParameters::read(&mut r)?;
        let mut object_names = Vec::new();
        while r.remaining() > 0 {
            let (language_code, name) = read_named(&mut r, "object_name_length", "object_name")?;
            object_names.push(ObjectName {
                language_code,
                name,
            });
        }
        Ok(Self {
            parameters,
            object_names,
        })
    }
}

impl Serialize for ObjectCarouselInfo<'_> {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        CarouselParameters::LEN
            + self
                .object_names
                .iter()
                .map(|n| named_len(&n.name))
                .sum::<usize>()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        need_out(buf, self.serialized_len(), "ObjectCarouselInfo")?;
        let mut w = Writer::new(buf);
        self.parameters.write(&mut w)?;
        for n in &self.object_names {
            write_named(&mut w, n.language_code, &n.name, "object_name_length")?;
        }
        Ok(w.position())
    }
}

/// `higher_protocol_id` — EN 301 192 Table 67.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum HigherProtocol {
    /// 1: differential GNSS data.
    Dgnss,
    /// 2: TPEG traffic data.
    Tpeg,
    /// 0 and 3..=15: reserved, preserved verbatim.
    Reserved(FieldValue<HIGHER_PROTOCOL_BITS>),
}

impl HigherProtocol {
    /// Decode the low 4 bits of `v`; every value maps.
    #[must_use]
    pub fn from_u8(v: u8) -> Self {
        match FieldValue::<HIGHER_PROTOCOL_BITS>::from_bits(v).get() {
            1 => Self::Dgnss,
            2 => Self::Tpeg,
            _ => Self::Reserved(FieldValue::from_bits(v)),
        }
    }

    /// The wire value.
    #[must_use]
    pub const fn to_u8(self) -> u8 {
        match self {
            Self::Dgnss => 1,
            Self::Tpeg => 2,
            Self::Reserved(v) => v.get(),
        }
    }

    /// The spec token.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Dgnss => "dGNSS data",
            Self::Tpeg => "TPEG",
            Self::Reserved(_) => "reserved",
        }
    }
}
broadcast_core::impl_spec_display!(HigherProtocol, Reserved);

/// `higher_protocol_asynchronous_data_info()` (`data_broadcast_id` 0x0009) —
/// EN 301 192 Table 66.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct HigherProtocolInfo<'a> {
    /// `higher_protocol_id`.
    pub protocol: HigherProtocol,
    /// `reserved` (4 bits, ones), preserved verbatim.
    pub reserved: ReservedOnes<HIGHER_PROTOCOL_RESERVED_BITS>,
    /// `private_data_byte` run.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub private_data: &'a [u8],
}

impl<'a> HigherProtocolInfo<'a> {
    /// Build with the reserved bits at ones.
    #[must_use]
    pub const fn new(protocol: HigherProtocol, private_data: &'a [u8]) -> Self {
        Self {
            protocol,
            reserved: ReservedOnes::<HIGHER_PROTOCOL_RESERVED_BITS>::FILL,
            private_data,
        }
    }
}

impl<'a> Parse<'a> for HigherProtocolInfo<'a> {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let mut r = Reader::new(bytes);
        let head = r.u8("higher_protocol_id")?;
        Ok(Self {
            protocol: HigherProtocol::from_u8(head >> HIGHER_PROTOCOL_SHIFT),
            reserved: ReservedOnes::from_bits(u64::from(head)),
            private_data: r.rest(),
        })
    }
}

impl Serialize for HigherProtocolInfo<'_> {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        BYTE_LEN + self.private_data.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        need_out(buf, self.serialized_len(), "HigherProtocolInfo")?;
        let mut w = Writer::new(buf);
        w.u8(
            (fit_mask(
                self.protocol.to_u8(),
                FieldValue::<HIGHER_PROTOCOL_BITS>::MASK,
                "higher_protocol_id",
            )? << HIGHER_PROTOCOL_SHIFT)
                | self.reserved.get() as u8,
            "higher_protocol_id",
        )?;
        w.bytes(self.private_data, "private_data_byte")?;
        Ok(w.position())
    }
}

/// One interactive application announced by a service or event — TS 102 809
/// Table 36.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ApplicationPresence<'a> {
    /// `organization_id`.
    pub organization_id: u32,
    /// `application_id`.
    pub application_id: u16,
    /// `reserved_future_use` (1 bit, one), preserved verbatim.
    pub reserved_future_use: ReservedOnes<APPLICATION_TYPE_RESERVED_BITS>,
    /// `application_type` (15 bits).
    pub application_type: ApplicationType,
    /// The profile loop.
    pub profiles: Vec<ApplicationProfile>,
    /// The application name loop.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub names: Vec<ApplicationNameEntry<'a>>,
    /// The `reserved_length`-delimited `reserved_future_use` bytes, preserved
    /// verbatim.
    pub reserved_bytes: &'a [u8],
    /// The `private_data_length`-delimited bytes.
    pub private_data: &'a [u8],
}

impl<'a> ApplicationPresence<'a> {
    /// The application `organization_id`/`application_id` with no profile,
    /// name or private data; the reserved bit is one.
    #[must_use]
    pub const fn new(
        organization_id: u32,
        application_id: u16,
        application_type: ApplicationType,
    ) -> Self {
        Self {
            organization_id,
            application_id,
            reserved_future_use: ReservedOnes::<APPLICATION_TYPE_RESERVED_BITS>::FILL,
            application_type,
            profiles: Vec::new(),
            names: Vec::new(),
            reserved_bytes: &[],
            private_data: &[],
        }
    }

    /// Set the profile loop.
    #[must_use]
    pub fn with_profiles(mut self, profiles: Vec<ApplicationProfile>) -> Self {
        self.profiles = profiles;
        self
    }

    /// Set the application name loop.
    #[must_use]
    pub fn with_names(mut self, names: Vec<ApplicationNameEntry<'a>>) -> Self {
        self.names = names;
        self
    }

    /// Set the private data.
    #[must_use]
    pub const fn with_private_data(mut self, private_data: &'a [u8]) -> Self {
        self.private_data = private_data;
        self
    }

    fn profiles_len(&self) -> usize {
        self.profiles.len() * PROFILE_LEN
    }

    fn names_len(&self) -> usize {
        self.names
            .iter()
            .map(|n| named_len(&n.application_name))
            .sum()
    }

    fn wire_len(&self) -> usize {
        U32_LEN
            + U16_LEN
            + U16_LEN
            + BYTE_LEN
            + self.profiles_len()
            + BYTE_LEN
            + self.names_len()
            + BYTE_LEN
            + self.reserved_bytes.len()
            + BYTE_LEN
            + self.private_data.len()
    }

    fn read(r: &mut Reader<'a>) -> Result<Self> {
        let organization_id = r.u32("organization_id")?;
        let application_id = r.u16("application_id")?;
        let (reserved_future_use, application_type) = read_application_type(r)?;
        let mut profile_loop = sized_run(r, "application_profile_length", "profile loop")?;
        let mut profiles = Vec::new();
        while profile_loop.remaining() > 0 {
            profiles.push(ApplicationProfile {
                profile: profile_loop.u16("application_profile")?,
                version_major: profile_loop.u8("version.major")?,
                version_minor: profile_loop.u8("version.minor")?,
                version_micro: profile_loop.u8("version.micro")?,
            });
        }
        let mut name_loop = sized_run(r, "application_names_length", "application name loop")?;
        let mut names = Vec::new();
        while name_loop.remaining() > 0 {
            let (language_code, application_name) = read_named(
                &mut name_loop,
                "application_name_length",
                "application_name",
            )?;
            names.push(ApplicationNameEntry {
                language_code,
                application_name,
            });
        }
        let reserved_bytes = sized_run(r, "reserved_length", "reserved_future_use")?.rest();
        let private_data = sized_run(r, "private_data_length", "private_data_byte")?.rest();
        Ok(Self {
            organization_id,
            application_id,
            reserved_future_use,
            application_type,
            profiles,
            names,
            reserved_bytes,
            private_data,
        })
    }

    fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        w.u32(self.organization_id, "organization_id")?;
        w.u16(self.application_id, "application_id")?;
        write_application_type(w, self.reserved_future_use, self.application_type)?;
        w.u8(
            fit_u8(self.profiles_len(), "application_profile_length")?,
            "application_profile_length",
        )?;
        for p in &self.profiles {
            w.u16(p.profile, "application_profile")?;
            w.u8(p.version_major, "version.major")?;
            w.u8(p.version_minor, "version.minor")?;
            w.u8(p.version_micro, "version.micro")?;
        }
        w.u8(
            fit_u8(self.names_len(), "application_names_length")?,
            "application_names_length",
        )?;
        for n in &self.names {
            write_named(
                w,
                n.language_code,
                &n.application_name,
                "application_name_length",
            )?;
        }
        w.u8(
            fit_u8(self.reserved_bytes.len(), "reserved_length")?,
            "reserved_length",
        )?;
        w.bytes(self.reserved_bytes, "reserved_future_use")?;
        w.u8(
            fit_u8(self.private_data.len(), "private_data_length")?,
            "private_data_length",
        )?;
        w.bytes(self.private_data, "private_data_byte")?;
        Ok(())
    }
}

/// The selector of a `data_broadcast_descriptor`, typed by
/// `data_broadcast_id`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum Selector<'a> {
    /// 0x0005: multiprotocol encapsulation.
    MultiprotocolEncapsulation(
        #[cfg_attr(feature = "serde", serde(borrow))] MultiprotocolEncapsulationInfo<'a>,
    ),
    /// 0x0006: data carousel.
    DataCarousel(DataCarouselInfo<'a>),
    /// 0x0007: object carousel.
    ObjectCarousel(ObjectCarouselInfo<'a>),
    /// 0x0009: a higher protocol on asynchronous data streams.
    HigherProtocol(HigherProtocolInfo<'a>),
    /// 0x00F2 and 0x0123 (HbbTV): the applications of a service or event.
    Applications(Vec<ApplicationPresence<'a>>),
    /// The bytes of an id for which no selector is defined; empty when the
    /// descriptor carries none.
    Raw(&'a [u8]),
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

impl<'a> Selector<'a> {
    /// Read `bytes` as the selector of `data_broadcast_id`. Never fails: see
    /// [`Self::Raw`] and [`Self::Unparsed`]. A structured selector that is
    /// absent (no bytes) is an empty [`Self::Raw`].
    #[must_use]
    pub fn read(data_broadcast_id: u16, bytes: &'a [u8]) -> Self {
        let typed = match data_broadcast_id {
            DATA_BROADCAST_ID_APPLICATION_PRESENCE | DATA_BROADCAST_ID_HBBTV => {
                read_applications(bytes).map(Self::Applications)
            }
            _ if bytes.is_empty() => Ok(Self::Raw(bytes)),
            DATA_BROADCAST_ID_MPE => {
                MultiprotocolEncapsulationInfo::parse(bytes).map(Self::MultiprotocolEncapsulation)
            }
            DATA_BROADCAST_ID_DATA_CAROUSEL => {
                DataCarouselInfo::parse(bytes).map(Self::DataCarousel)
            }
            DATA_BROADCAST_ID_OBJECT_CAROUSEL => {
                ObjectCarouselInfo::parse(bytes).map(Self::ObjectCarousel)
            }
            DATA_BROADCAST_ID_HIGHER_PROTOCOL => {
                HigherProtocolInfo::parse(bytes).map(Self::HigherProtocol)
            }
            _ => Ok(Self::Raw(bytes)),
        };
        typed.unwrap_or_else(|error| Self::Unparsed { bytes, error })
    }
}

impl Serialize for Selector<'_> {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        match self {
            Self::MultiprotocolEncapsulation(i) => i.serialized_len(),
            Self::DataCarousel(i) => i.serialized_len(),
            Self::ObjectCarousel(i) => i.serialized_len(),
            Self::HigherProtocol(i) => i.serialized_len(),
            Self::Applications(apps) => apps.iter().map(ApplicationPresence::wire_len).sum(),
            Self::Raw(bytes) | Self::Unparsed { bytes, .. } => bytes.len(),
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        match self {
            Self::MultiprotocolEncapsulation(i) => i.serialize_into(buf),
            Self::DataCarousel(i) => i.serialize_into(buf),
            Self::ObjectCarousel(i) => i.serialize_into(buf),
            Self::HigherProtocol(i) => i.serialize_into(buf),
            Self::Applications(apps) => {
                need_out(buf, self.serialized_len(), "ApplicationPresence")?;
                let mut w = Writer::new(buf);
                for app in apps {
                    app.write(&mut w)?;
                }
                Ok(w.position())
            }
            Self::Raw(bytes) | Self::Unparsed { bytes, .. } => {
                let mut w = Writer::new(buf);
                w.bytes(bytes, "selector_byte")?;
                Ok(w.position())
            }
        }
    }
}

fn read_applications(bytes: &[u8]) -> Result<Vec<ApplicationPresence<'_>>> {
    let mut r = Reader::new(bytes);
    let mut apps = Vec::new();
    while r.remaining() > 0 {
        apps.push(ApplicationPresence::read(&mut r)?);
    }
    Ok(apps)
}

/// `reserved_future_use(1)` + `application_type(15)` (TS 102 809 Tables 19
/// and 36).
pub(in crate::descriptors) fn read_application_type(
    r: &mut Reader<'_>,
) -> Result<(
    ReservedOnes<APPLICATION_TYPE_RESERVED_BITS>,
    ApplicationType,
)> {
    let word = r.u16("application_type")?;
    Ok((
        ReservedOnes::from_bits(u64::from(word >> APPLICATION_TYPE_RESERVED_SHIFT)),
        ApplicationType::from_u16(word & APPLICATION_TYPE_MASK),
    ))
}

/// The inverse of [`read_application_type`].
pub(in crate::descriptors) fn write_application_type(
    w: &mut Writer<'_>,
    reserved: ReservedOnes<APPLICATION_TYPE_RESERVED_BITS>,
    application_type: ApplicationType,
) -> Result<()> {
    let value = fit_mask(
        application_type.to_u16(),
        APPLICATION_TYPE_MASK,
        "application_type",
    )?;
    let reserved = (reserved.get() as u16) << APPLICATION_TYPE_RESERVED_SHIFT;
    Ok(w.u16(reserved | value, "application_type")?)
}

fn named_len(text: &DvbText<'_>) -> usize {
    LANG_CODE_LEN + BYTE_LEN + text.len()
}

fn read_named<'a>(
    r: &mut Reader<'a>,
    length_field: &'static str,
    text_field: &'static str,
) -> Result<(LangCode, DvbText<'a>)> {
    let language_code = LangCode::new(*r.array::<LANG_CODE_LEN>("ISO_639_language_code")?);
    let text = DvbText::new(sized_run(r, length_field, text_field)?.rest());
    Ok((language_code, text))
}

fn write_named(
    w: &mut Writer<'_>,
    language_code: LangCode,
    text: &DvbText<'_>,
    length_field: &'static str,
) -> Result<()> {
    w.bytes(&language_code.get(), "ISO_639_language_code")?;
    w.u8(fit_u8(text.len(), length_field)?, length_field)?;
    Ok(w.bytes(text.raw(), "text")?)
}

#[cfg(test)]
mod tests {
    use super::super::DataBroadcastDescriptor;
    use super::*;
    use alloc::vec;

    fn descriptor<'a>(
        id: u16,
        selector: &Selector<'_>,
        storage: &'a mut Vec<u8>,
    ) -> Result<DataBroadcastDescriptor<'a>> {
        DataBroadcastDescriptor::with_selector(
            id,
            7,
            selector,
            LangCode::new(*b"eng"),
            DvbText::new(b"t"),
            storage,
        )
    }

    fn wire(id: u16, selector: &[u8]) -> Vec<u8> {
        let mut v = vec![0x64, 9 + selector.len() as u8];
        v.extend_from_slice(&id.to_be_bytes());
        v.extend_from_slice(&[7, selector.len() as u8]);
        v.extend_from_slice(selector);
        v.extend_from_slice(b"eng\x01t");
        v
    }

    fn parameters() -> CarouselParameters {
        let mut p = CarouselParameters::new(CarouselType::TwoLayer, 0x20_0001);
        p.transaction_id = Some(0x8000_0002);
        p.time_out_dsi_ms = Some(1000);
        p
    }

    const PARAMETERS: [u8; 16] = [
        0xBF, 0x80, 0, 0, 2, 0, 0, 0x03, 0xE8, 0xFF, 0xFF, 0xFF, 0xFF, 0xE0, 0, 1,
    ];

    fn application() -> ApplicationPresence<'static> {
        ApplicationPresence::new(0x0102_0304, 0x0506, ApplicationType::HbbTv)
            .with_profiles(vec![ApplicationProfile {
                profile: 0x0001,
                version_major: 1,
                version_minor: 7,
                version_micro: 2,
            }])
            .with_names(vec![
                ApplicationNameEntry {
                    language_code: LangCode::new(*b"eng"),
                    application_name: DvbText::new(b"A"),
                },
                ApplicationNameEntry {
                    language_code: LangCode::new(*b"fra"),
                    application_name: DvbText::new(b""),
                },
            ])
            .with_private_data(&[0xEE])
    }

    const APPLICATION: [u8; 26] = [
        1, 2, 3, 4, 5, 6, 0x80, 0x10, 5, 0, 1, 1, 7, 2, 9, b'e', b'n', b'g', 1, b'A', b'f', b'r',
        b'a', 0, 0, 1,
    ];

    fn cases() -> Vec<(u16, Selector<'static>, Vec<u8>)> {
        let mut mpe = MultiprotocolEncapsulationInfo::new(
            MacAddressRange::Reserved(FieldValue::from_bits(7)),
            false,
            DatagramAlignment::Bits32,
            4,
        );
        mpe.reserved = ReservedOnes::from_bits(0b010);
        mpe.trailing = &[9];
        let mut odd = parameters();
        odd.carousel_type = CarouselType::Reserved(FieldValue::from_bits(3));
        odd.reserved = ReservedOnes::from_bits(1);
        odd.reserved_leak_rate = ReservedOnes::from_bits(0);
        let mut data = DataCarouselInfo::new(odd);
        data.trailing = &[0xAA, 0xBB];
        let mut odd_wire = PARAMETERS.to_vec();
        odd_wire[0] = 0xC1;
        odd_wire[13] = 0x20;
        odd_wire.extend_from_slice(&[0xAA, 0xBB]);
        let mut object = PARAMETERS.to_vec();
        object.extend_from_slice(b"eng\x02goita\x00");
        let mut app = APPLICATION.to_vec();
        app.push(0xEE);
        let mut reserved_app = ApplicationPresence::new(1, 2, ApplicationType::Reserved(0x7FFF));
        reserved_app.reserved_future_use = ReservedOnes::from_bits(0);
        reserved_app.reserved_bytes = &[0xFF, 0xFE];
        let mut two_apps = app.clone();
        two_apps.extend_from_slice(&[0, 0, 0, 1, 0, 2, 0x7F, 0xFF, 0, 0, 2, 0xFF, 0xFE, 0]);
        vec![
            (
                DATA_BROADCAST_ID_MPE,
                Selector::MultiprotocolEncapsulation(MultiprotocolEncapsulationInfo::new(
                    MacAddressRange::Bytes6To1,
                    true,
                    DatagramAlignment::Bits8,
                    1,
                )),
                vec![0xD7, 1],
            ),
            (
                DATA_BROADCAST_ID_MPE,
                Selector::MultiprotocolEncapsulation(mpe),
                vec![0xEA, 4, 9],
            ),
            (
                DATA_BROADCAST_ID_DATA_CAROUSEL,
                Selector::DataCarousel(DataCarouselInfo::new(parameters())),
                PARAMETERS.to_vec(),
            ),
            (
                DATA_BROADCAST_ID_DATA_CAROUSEL,
                Selector::DataCarousel(data),
                odd_wire,
            ),
            (
                DATA_BROADCAST_ID_OBJECT_CAROUSEL,
                Selector::ObjectCarousel(ObjectCarouselInfo::new(parameters(), vec![])),
                PARAMETERS.to_vec(),
            ),
            (
                DATA_BROADCAST_ID_OBJECT_CAROUSEL,
                Selector::ObjectCarousel(ObjectCarouselInfo::new(
                    parameters(),
                    vec![
                        ObjectName::new(LangCode::new(*b"eng"), DvbText::new(b"go")),
                        ObjectName::new(LangCode::new(*b"ita"), DvbText::new(b"")),
                    ],
                )),
                object,
            ),
            (
                DATA_BROADCAST_ID_HIGHER_PROTOCOL,
                Selector::HigherProtocol(HigherProtocolInfo::new(HigherProtocol::Tpeg, &[1, 2])),
                vec![0x2F, 1, 2],
            ),
            (
                DATA_BROADCAST_ID_APPLICATION_PRESENCE,
                Selector::Applications(vec![application(), reserved_app]),
                two_apps,
            ),
            (
                DATA_BROADCAST_ID_HBBTV,
                Selector::Applications(vec![application()]),
                app,
            ),
            (
                DATA_BROADCAST_ID_APPLICATION_PRESENCE,
                Selector::Applications(vec![]),
                vec![],
            ),
            (0x0001, Selector::Raw(&[]), vec![]),
            (0x000A, Selector::Raw(&[1, 2]), vec![1, 2]),
        ]
    }

    #[test]
    fn round_trip_every_branch() {
        for (id, selector, bytes) in cases() {
            assert_eq!(selector.try_to_bytes().unwrap(), bytes, "{id:#06x}");
            let mut storage = vec![0xFF];
            let d = descriptor(id, &selector, &mut storage).unwrap();
            assert_eq!(d.typed_selector(), selector, "{id:#06x}");
            let wire = wire(id, &bytes);
            assert_eq!(d.try_to_bytes().unwrap(), wire, "{id:#06x}");
            assert_eq!(DataBroadcastDescriptor::parse(&wire).unwrap(), d);
        }
    }

    /// A selector cut anywhere, or with any byte replaced, never fails the
    /// descriptor and is written back unchanged from its typed form.
    #[test]
    fn hostile_selectors_keep_their_bytes() {
        let rewrite = |id: u16, selector: &[u8]| {
            let wire = wire(id, selector);
            let d = DataBroadcastDescriptor::parse(&wire).unwrap();
            assert_eq!(d.typed_selector().try_to_bytes().unwrap(), selector);
        };
        for (id, _, bytes) in cases() {
            for cut in 0..=bytes.len() {
                rewrite(id, &bytes[..cut]);
            }
            for i in 0..bytes.len() {
                for v in [0x00, 0x01, 0x7F, 0x80, 0xFF] {
                    let mut b = bytes.clone();
                    b[i] = v;
                    rewrite(id, &b);
                }
            }
        }
        assert!(matches!(
            Selector::read(DATA_BROADCAST_ID_MPE, &[0xD7]),
            Selector::Unparsed {
                bytes: [0xD7],
                error: Error::BufferTooShort(_)
            }
        ));
    }

    fn assert_all_differ<T>(base: &T, changes: &[fn(&mut T)])
    where
        T: Clone + Serialize<Error = Error>,
    {
        let before = base.try_to_bytes().unwrap();
        for (i, change) in changes.iter().enumerate() {
            let mut changed = base.clone();
            change(&mut changed);
            assert_ne!(changed.try_to_bytes().unwrap(), before, "change {i}");
        }
    }

    #[test]
    fn changing_any_field_changes_the_bytes() {
        assert_all_differ(
            &MultiprotocolEncapsulationInfo::new(
                MacAddressRange::Byte6,
                false,
                DatagramAlignment::Bits8,
                1,
            ),
            &[
                |i| i.mac_address_range = MacAddressRange::Bytes6To2,
                |i| i.mac_ip_mapping = true,
                |i| i.alignment = DatagramAlignment::Bits32,
                |i| i.reserved = ReservedOnes::from_bits(0),
                |i| i.max_sections_per_datagram = 2,
                |i| i.trailing = &[0],
            ],
        );
        assert_all_differ(
            &DataCarouselInfo::new(parameters()),
            &[
                |i| i.parameters.carousel_type = CarouselType::OneLayer,
                |i| i.parameters.reserved = ReservedOnes::from_bits(0),
                |i| i.parameters.transaction_id = None,
                |i| i.parameters.time_out_dsi_ms = None,
                |i| i.parameters.time_out_dii_ms = Some(1),
                |i| i.parameters.reserved_leak_rate = ReservedOnes::from_bits(0),
                |i| i.parameters.leak_rate = 0,
                |i| i.trailing = &[0],
            ],
        );
        assert_all_differ(
            &HigherProtocolInfo::new(HigherProtocol::Dgnss, &[1]),
            &[
                |i| i.protocol = HigherProtocol::Tpeg,
                |i| i.reserved = ReservedOnes::from_bits(0),
                |i| i.private_data = &[2],
            ],
        );
        let app = |change: fn(&mut ApplicationPresence<'_>)| {
            let mut app = application();
            change(&mut app);
            Selector::Applications(vec![app]).try_to_bytes().unwrap()
        };
        let base = app(|_| {});
        let changes: [fn(&mut ApplicationPresence<'_>); 12] = [
            |a| a.organization_id = 0,
            |a| a.application_id = 0,
            |a| a.reserved_future_use = ReservedOnes::from_bits(0),
            |a| a.application_type = ApplicationType::DvbJ,
            |a| a.profiles[0].profile = 0,
            |a| a.profiles[0].version_major = 0,
            |a| a.profiles[0].version_minor = 0,
            |a| a.profiles[0].version_micro = 0,
            |a| a.names[0].language_code = LangCode::new(*b"deu"),
            |a| a.names[0].application_name = DvbText::new(b"B"),
            |a| a.reserved_bytes = &[0],
            |a| a.private_data = &[0],
        ];
        for (i, change) in changes.into_iter().enumerate() {
            assert_ne!(app(change), base, "change {i}");
        }
    }

    #[test]
    fn values_the_syntax_cannot_carry_are_refused() {
        let mut storage = Vec::new();
        let rate = CarouselParameters::new(CarouselType::OneLayer, LEAK_RATE_MASK + 1);
        assert!(matches!(
            descriptor(
                DATA_BROADCAST_ID_DATA_CAROUSEL,
                &Selector::DataCarousel(DataCarouselInfo::new(rate)),
                &mut storage
            ),
            Err(Error::FieldOverflow(_))
        ));
        let app = ApplicationPresence::new(1, 1, ApplicationType::Reserved(0x8000));
        assert!(matches!(
            descriptor(
                DATA_BROADCAST_ID_APPLICATION_PRESENCE,
                &Selector::Applications(vec![app]),
                &mut storage
            ),
            Err(Error::FieldOverflow(_))
        ));
    }

    #[test]
    fn leak_rate_is_in_units_of_50_bytes_per_second() {
        let p = CarouselParameters::new(CarouselType::OneLayer, 3);
        assert_eq!(p.leak_rate_bytes_per_second(), 150);
    }

    #[cfg(feature = "serde")]
    #[test]
    fn json_carries_the_typed_selector_beside_the_bytes() {
        let bytes = wire(DATA_BROADCAST_ID_MPE, &[0xD7, 1]);
        let json = serde_json::to_value(DataBroadcastDescriptor::parse(&bytes).unwrap()).unwrap();
        assert_eq!(json["selector"][0], 0xD7);
        let mpe = &json["typed_selector"]["MultiprotocolEncapsulation"];
        assert_eq!(mpe["mac_ip_mapping"], true);
        let bytes = wire(1, &[1]);
        let json = serde_json::to_value(DataBroadcastDescriptor::parse(&bytes).unwrap()).unwrap();
        assert!(json.get("typed_selector").is_none());
    }
}
