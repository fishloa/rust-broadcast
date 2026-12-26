//! Linkage contents defined outside EN 300 468: the bytes after the fixed
//! fields of a `linkage_descriptor` (tag 0x4A) for the `linkage_type` values
//! whose layout a companion standard gives.
//!
//! | `linkage_type` | Type | Standard |
//! |---|---|---|
//! | 0x09 | [`SsuLinkage`] | ETSI TS 102 006 V1.4.1 §6.1.0, Table 1 |
//! | 0x0A | [`SsuScanLinkage`] | ETSI TS 102 006 V1.4.1 §6.1.1, Tables 2-3 |
//! | 0x0B | [`IpMacLinkage`] | ETSI EN 301 192 V1.7.1 §8.2.1, Table 9 |
//! | 0x0C | [`IpMacScanLinkage`] | ETSI EN 301 192 V1.7.1 §8.2.2, Tables 10-11 |
//! | 0x20 | [`FontLinkage`] | ETSI EN 303 560 V1.1.1 §5.3.2.2, Tables 19-20 |
//! | 0x21 | [`NativeIpLinkage`] | ETSI TS 103 876 V1.1.1 §A.3.2, Table A.3.2-1 |
//!
//! 0x09 and 0x0B are checked against real captures. No capture carries 0x0A,
//! 0x0C, 0x20 or 0x21: those are built from the specification only.

use crate::descriptors::data_broadcast_id::OUI_LEN;
use crate::error::{Error, Result};
use crate::text::{DvbText, LANG_CODE_LEN, LangCode};
use crate::wire::{U16_LEN, sized_run};
use alloc::vec::Vec;
use broadcast_core::error::InvalidField;
use broadcast_core::len::{fit_mask, fit_u8, need_out};
use broadcast_core::reserved::ReservedZero;
use broadcast_core::wire::{Reader, Writer};
use broadcast_core::{Parse, Serialize};

/// Width of a one-byte length, count or code field.
const BYTE_LEN: usize = 1;
/// Width of a `platform_id`, bytes.
const PLATFORM_ID_LEN: usize = 3;
/// Mask of `essential_font_download_flag`.
const ESSENTIAL_FONT_MASK: u8 = 0x80;
/// Mask of the 7-bit `font_id`.
const FONT_ID_MASK: u8 = 0x7F;
/// Mask of `BootstrapType`.
const BOOTSTRAP_TYPE_MASK: u8 = 0x80;
/// Width of the `reserved_zero_future_use` after `BootstrapType`.
pub const BOOTSTRAP_RESERVED_BITS: u32 = 7;

/// `table_type` of a scan linkage: which table on the linked transport stream
/// holds the detailed signalling (TS 102 006 Table 3 for `linkage_type` 0x0A,
/// EN 301 192 Table 11 for 0x0C; the two are identical).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum ScanTableType {
    /// 0x00: not defined.
    NotDefined,
    /// 0x01: NIT.
    Nit,
    /// 0x02: BAT.
    Bat,
    /// 0x03..=0xFF: reserved for future use, preserved verbatim.
    Reserved(u8),
}

impl ScanTableType {
    /// Decode the wire value; every value maps.
    #[must_use]
    pub fn from_u8(v: u8) -> Self {
        match v {
            0x00 => Self::NotDefined,
            0x01 => Self::Nit,
            0x02 => Self::Bat,
            v => Self::Reserved(v),
        }
    }

    /// The wire value.
    #[must_use]
    pub const fn to_u8(self) -> u8 {
        match self {
            Self::NotDefined => 0x00,
            Self::Nit => 0x01,
            Self::Bat => 0x02,
            Self::Reserved(v) => v,
        }
    }

    /// The spec token.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::NotDefined => "not defined",
            Self::Nit => "NIT",
            Self::Bat => "BAT",
            Self::Reserved(_) => "reserved",
        }
    }
}
broadcast_core::impl_spec_display!(ScanTableType, Reserved);

/// One organisation of an [`SsuLinkage`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SsuLinkageOui<'a> {
    /// `OUI`: the IEEE identifier of the organisation offering the update.
    /// 0x00015A (DVB) stands for any organisation.
    pub oui: [u8; OUI_LEN],
    /// `selector_byte` run. Its content is private to the owner of the OUI.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub selector: &'a [u8],
}

impl<'a> SsuLinkageOui<'a> {
    /// An entry for `oui` with its private `selector` bytes.
    #[must_use]
    pub const fn new(oui: [u8; OUI_LEN], selector: &'a [u8]) -> Self {
        Self { oui, selector }
    }
}

/// `system_software_update_link_structure()` (`linkage_type` 0x09) — TS 102 006
/// Table 1.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SsuLinkage<'a> {
    /// The OUI loop, in wire order.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub ouis: Vec<SsuLinkageOui<'a>>,
    /// `private_data_byte` run after the loop.
    pub private_data: &'a [u8],
}

impl<'a> SsuLinkage<'a> {
    /// Build from the OUI loop and the private bytes after it.
    #[must_use]
    pub const fn new(ouis: Vec<SsuLinkageOui<'a>>, private_data: &'a [u8]) -> Self {
        Self { ouis, private_data }
    }

    fn loop_len(&self) -> usize {
        self.ouis
            .iter()
            .map(|o| OUI_LEN + BYTE_LEN + o.selector.len())
            .sum()
    }
}

impl<'a> Parse<'a> for SsuLinkage<'a> {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let mut r = Reader::new(bytes);
        let mut entries = sized_run(&mut r, "OUI_data_length", "OUI loop")?;
        let mut ouis = Vec::new();
        while entries.remaining() > 0 {
            let oui = *entries.array::<OUI_LEN>("OUI")?;
            let selector_length = usize::from(entries.u8("selector_length")?);
            let selector = entries.bytes(selector_length, "selector_byte")?;
            ouis.push(SsuLinkageOui { oui, selector });
        }
        Ok(Self {
            ouis,
            private_data: r.rest(),
        })
    }
}

impl Serialize for SsuLinkage<'_> {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        BYTE_LEN + self.loop_len() + self.private_data.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        need_out(buf, self.serialized_len(), "SsuLinkage")?;
        let mut w = Writer::new(buf);
        w.u8(
            fit_u8(self.loop_len(), "OUI_data_length")?,
            "OUI_data_length",
        )?;
        for o in &self.ouis {
            w.bytes(&o.oui, "OUI")?;
            w.u8(
                fit_u8(o.selector.len(), "selector_length")?,
                "selector_length",
            )?;
            w.bytes(o.selector, "selector_byte")?;
        }
        w.bytes(self.private_data, "private_data_byte")?;
        Ok(w.position())
    }
}

/// SSU scan linkage (`linkage_type` 0x0A) — TS 102 006 Table 2.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SsuScanLinkage<'a> {
    /// `table_type`: whether the linked transport stream carries the software
    /// update signalling in its NIT or in a BAT.
    pub table_type: ScanTableType,
    /// Bytes after the syntax, preserved verbatim.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub trailing: &'a [u8],
}

impl SsuScanLinkage<'_> {
    /// Build with no trailing bytes.
    #[must_use]
    pub const fn new(table_type: ScanTableType) -> Self {
        Self {
            table_type,
            trailing: &[],
        }
    }
}

impl<'a> Parse<'a> for SsuScanLinkage<'a> {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let mut r = Reader::new(bytes);
        Ok(Self {
            table_type: ScanTableType::from_u8(r.u8("table_type")?),
            trailing: r.rest(),
        })
    }
}

impl Serialize for SsuScanLinkage<'_> {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        BYTE_LEN + self.trailing.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        need_out(buf, self.serialized_len(), "SsuScanLinkage")?;
        let mut w = Writer::new(buf);
        w.u8(self.table_type.to_u8(), "table_type")?;
        w.bytes(self.trailing, "trailing")?;
        Ok(w.position())
    }
}

/// The name of an IP/MAC platform in one language.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct PlatformName<'a> {
    /// `ISO_639_language_code`.
    pub language_code: LangCode,
    /// `platform_name` (EN 300 468 Annex A text).
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub name: DvbText<'a>,
}

impl<'a> PlatformName<'a> {
    /// A `name` in `language_code`.
    #[must_use]
    pub const fn new(language_code: LangCode, name: DvbText<'a>) -> Self {
        Self {
            language_code,
            name,
        }
    }
}

/// One IP/MAC platform of an [`IpMacLinkage`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct IpMacPlatform<'a> {
    /// `platform_id` (24 bits; allocated in TS 101 162).
    pub platform_id: u32,
    /// The platform name loop, in wire order.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub names: Vec<PlatformName<'a>>,
}

impl<'a> IpMacPlatform<'a> {
    /// The platform `platform_id` with its names.
    #[must_use]
    pub const fn new(platform_id: u32, names: Vec<PlatformName<'a>>) -> Self {
        Self { platform_id, names }
    }

    fn names_len(&self) -> usize {
        self.names
            .iter()
            .map(|n| LANG_CODE_LEN + BYTE_LEN + n.name.len())
            .sum()
    }
}

/// Linkage to an IP/MAC Notification Table (`linkage_type` 0x0B) — EN 301 192
/// Table 9.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct IpMacLinkage<'a> {
    /// The platform loop, in wire order.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub platforms: Vec<IpMacPlatform<'a>>,
    /// `private_data_byte` run after the loop.
    pub private_data: &'a [u8],
}

impl<'a> IpMacLinkage<'a> {
    /// Build from the platform loop and the private bytes after it.
    #[must_use]
    pub const fn new(platforms: Vec<IpMacPlatform<'a>>, private_data: &'a [u8]) -> Self {
        Self {
            platforms,
            private_data,
        }
    }

    fn loop_len(&self) -> usize {
        self.platforms
            .iter()
            .map(|p| PLATFORM_ID_LEN + BYTE_LEN + p.names_len())
            .sum()
    }
}

impl<'a> Parse<'a> for IpMacLinkage<'a> {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let mut r = Reader::new(bytes);
        let mut entries = sized_run(&mut r, "platform_id_data_length", "platform_id loop")?;
        let mut platforms = Vec::new();
        while entries.remaining() > 0 {
            let platform_id = entries.u24("platform_id")?;
            let mut name_loop = sized_run(
                &mut entries,
                "platform_name_loop_length",
                "platform_name loop",
            )?;
            let mut names = Vec::new();
            while name_loop.remaining() > 0 {
                let language_code =
                    LangCode::new(*name_loop.array::<LANG_CODE_LEN>("ISO_639_language_code")?);
                let length = usize::from(name_loop.u8("platform_name_length")?);
                let name = DvbText::new(name_loop.bytes(length, "platform_name")?);
                names.push(PlatformName {
                    language_code,
                    name,
                });
            }
            platforms.push(IpMacPlatform { platform_id, names });
        }
        Ok(Self {
            platforms,
            private_data: r.rest(),
        })
    }
}

impl Serialize for IpMacLinkage<'_> {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        BYTE_LEN + self.loop_len() + self.private_data.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        need_out(buf, self.serialized_len(), "IpMacLinkage")?;
        let mut w = Writer::new(buf);
        w.u8(
            fit_u8(self.loop_len(), "platform_id_data_length")?,
            "platform_id_data_length",
        )?;
        for p in &self.platforms {
            w.u24::<Error>(p.platform_id, "platform_id")?;
            w.u8(
                fit_u8(p.names_len(), "platform_name_loop_length")?,
                "platform_name_loop_length",
            )?;
            for n in &p.names {
                w.bytes(&n.language_code.get(), "ISO_639_language_code")?;
                w.u8(
                    fit_u8(n.name.len(), "platform_name_length")?,
                    "platform_name_length",
                )?;
                w.bytes(n.name.raw(), "platform_name")?;
            }
        }
        w.bytes(self.private_data, "private_data_byte")?;
        Ok(w.position())
    }
}

/// Deferred linkage to the table that lists the IP/MAC Notification Tables
/// (`linkage_type` 0x0C) — EN 301 192 Table 10.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct IpMacScanLinkage<'a> {
    /// `table_type`: NIT or BAT.
    pub table_type: ScanTableType,
    /// `bouquet_id` of the IP/MAC Notification BAT; on the wire if and only if
    /// `table_type` is [`ScanTableType::Bat`]. Serialization refuses any other
    /// combination.
    pub bouquet_id: Option<u16>,
    /// Bytes after the syntax, preserved verbatim.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub trailing: &'a [u8],
}

impl IpMacScanLinkage<'_> {
    /// A link to the IP/MAC Notification BAT `bouquet_id`.
    #[must_use]
    pub const fn bat(bouquet_id: u16) -> Self {
        Self {
            table_type: ScanTableType::Bat,
            bouquet_id: Some(bouquet_id),
            trailing: &[],
        }
    }

    /// A link to the NIT of the linked transport stream.
    #[must_use]
    pub const fn nit() -> Self {
        Self {
            table_type: ScanTableType::Nit,
            bouquet_id: None,
            trailing: &[],
        }
    }
}

impl<'a> Parse<'a> for IpMacScanLinkage<'a> {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let mut r = Reader::new(bytes);
        let table_type = ScanTableType::from_u8(r.u8("table_type")?);
        let bouquet_id = if table_type == ScanTableType::Bat {
            Some(r.u16("bouquet_id")?)
        } else {
            None
        };
        Ok(Self {
            table_type,
            bouquet_id,
            trailing: r.rest(),
        })
    }
}

impl Serialize for IpMacScanLinkage<'_> {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        BYTE_LEN + self.bouquet_id.map_or(0, |_| U16_LEN) + self.trailing.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        need_out(buf, self.serialized_len(), "IpMacScanLinkage")?;
        let on_wire = ScanTableType::from_u8(self.table_type.to_u8());
        if self.bouquet_id.is_some() != (on_wire == ScanTableType::Bat) {
            return Err(InvalidField::new(
                "bouquet_id",
                "present if and only if table_type is BAT (0x02)",
            )
            .into());
        }
        let mut w = Writer::new(buf);
        w.u8(self.table_type.to_u8(), "table_type")?;
        if let Some(id) = self.bouquet_id {
            w.u16(id, "bouquet_id")?;
        }
        w.bytes(self.trailing, "trailing")?;
        Ok(w.position())
    }
}

/// One downloadable font of a [`FontLinkage`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct LinkedFont {
    /// `essential_font_download_flag`: the subtitles cannot be shown without
    /// this font.
    pub essential: bool,
    /// `font_id` (7 bits) in the linked DFIT; 0x70..=0x7F are reserved.
    pub font_id: u8,
}

impl LinkedFont {
    /// The font `font_id`.
    #[must_use]
    pub const fn new(essential: bool, font_id: u8) -> Self {
        Self { essential, font_id }
    }
}

/// Downloadable font info linkage (`linkage_type` 0x20) — EN 303 560 Table 19.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct FontLinkage<'a> {
    /// The font loop, in wire order.
    pub fonts: Vec<LinkedFont>,
    /// `reserved_zero_future_use` run after the loop, preserved verbatim.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub reserved_zero_future_use: &'a [u8],
}

impl FontLinkage<'_> {
    /// Build from the font loop with no reserved bytes after it.
    #[must_use]
    pub const fn new(fonts: Vec<LinkedFont>) -> Self {
        Self {
            fonts,
            reserved_zero_future_use: &[],
        }
    }
}

impl<'a> Parse<'a> for FontLinkage<'a> {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let mut r = Reader::new(bytes);
        let font_count = usize::from(r.u8("font_count")?);
        let fonts = r
            .bytes(font_count, "font loop")?
            .iter()
            .map(|b| LinkedFont {
                essential: b & ESSENTIAL_FONT_MASK != 0,
                font_id: b & FONT_ID_MASK,
            })
            .collect();
        Ok(Self {
            fonts,
            reserved_zero_future_use: r.rest(),
        })
    }
}

impl Serialize for FontLinkage<'_> {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        BYTE_LEN + self.fonts.len() + self.reserved_zero_future_use.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        need_out(buf, self.serialized_len(), "FontLinkage")?;
        let mut w = Writer::new(buf);
        w.u8(fit_u8(self.fonts.len(), "font_count")?, "font_count")?;
        for f in &self.fonts {
            let flag = if f.essential { ESSENTIAL_FONT_MASK } else { 0 };
            w.u8(flag | fit_mask(f.font_id, FONT_ID_MASK, "font_id")?, "font")?;
        }
        w.bytes(self.reserved_zero_future_use, "reserved_zero_future_use")?;
        Ok(w.position())
    }
}

/// `BootstrapType`: what the Network Information File of a Native IP bootstrap
/// stream describes — TS 103 876 §A.3.2.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum BootstrapType {
    /// 0: the complete physical network of a technical operator.
    TechnicalOperator,
    /// 1: the streams of a commercial operator for one bouquet.
    CommercialOperator,
}

impl BootstrapType {
    /// The spec token.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::TechnicalOperator => "Technical Operator",
            Self::CommercialOperator => "Commercial Operator",
        }
    }
}
broadcast_core::impl_spec_display!(BootstrapType);

/// Linkage to a Native IP bootstrap stream (`linkage_type` 0x21) — TS 103 876
/// Table A.3.2-1.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct NativeIpLinkage<'a> {
    /// `provider_name` (EN 300 468 Annex A text).
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub provider_name: DvbText<'a>,
    /// `BootstrapType`.
    pub bootstrap_type: BootstrapType,
    /// `reserved_zero_future_use` (7 bits), preserved verbatim.
    pub reserved_zero_future_use: ReservedZero<BOOTSTRAP_RESERVED_BITS>,
    /// `private_data_byte` run.
    pub private_data: &'a [u8],
}

impl<'a> NativeIpLinkage<'a> {
    /// Build with the reserved bits at zero.
    #[must_use]
    pub const fn new(
        provider_name: DvbText<'a>,
        bootstrap_type: BootstrapType,
        private_data: &'a [u8],
    ) -> Self {
        Self {
            provider_name,
            bootstrap_type,
            reserved_zero_future_use: ReservedZero::<BOOTSTRAP_RESERVED_BITS>::FILL,
            private_data,
        }
    }
}

impl<'a> Parse<'a> for NativeIpLinkage<'a> {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let mut r = Reader::new(bytes);
        let length = usize::from(r.u8("provider_name_length")?);
        let provider_name = DvbText::new(r.bytes(length, "provider_name")?);
        let flags = r.u8("BootstrapType")?;
        Ok(Self {
            provider_name,
            bootstrap_type: if flags & BOOTSTRAP_TYPE_MASK == 0 {
                BootstrapType::TechnicalOperator
            } else {
                BootstrapType::CommercialOperator
            },
            reserved_zero_future_use: ReservedZero::from_bits(u64::from(flags)),
            private_data: r.rest(),
        })
    }
}

impl Serialize for NativeIpLinkage<'_> {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        BYTE_LEN + self.provider_name.len() + BYTE_LEN + self.private_data.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        need_out(buf, self.serialized_len(), "NativeIpLinkage")?;
        let mut w = Writer::new(buf);
        w.u8(
            fit_u8(self.provider_name.len(), "provider_name_length")?,
            "provider_name_length",
        )?;
        w.bytes(self.provider_name.raw(), "provider_name")?;
        let flag = match self.bootstrap_type {
            BootstrapType::TechnicalOperator => 0,
            BootstrapType::CommercialOperator => BOOTSTRAP_TYPE_MASK,
        };
        w.u8(
            flag | self.reserved_zero_future_use.get() as u8,
            "BootstrapType",
        )?;
        w.bytes(self.private_data, "private_data_byte")?;
        Ok(w.position())
    }
}

#[cfg(test)]
mod tests {
    use super::super::{LinkageData, LinkageDescriptor, LinkageType, TAG};
    use super::*;
    use alloc::vec;

    fn wire(linkage_type: u8, tail: &[u8]) -> Vec<u8> {
        let mut v = vec![TAG, 7 + tail.len() as u8, 0, 1, 0, 2, 0, 3, linkage_type];
        v.extend_from_slice(tail);
        v
    }

    fn descriptor(linkage_type: u8, linkage_data: LinkageData<'_>) -> LinkageDescriptor<'_> {
        LinkageDescriptor {
            transport_stream_id: 1,
            original_network_id: 2,
            service_id: 3,
            linkage_type: LinkageType::from_u8(linkage_type),
            linkage_data,
            private_data: &[],
        }
    }

    /// Typed data writes `tail`, and the written descriptor reads back as the
    /// same typed data.
    fn check(linkage_type: u8, data: LinkageData<'_>, tail: &[u8]) {
        let bytes = descriptor(linkage_type, data.clone())
            .try_to_bytes()
            .unwrap();
        assert_eq!(bytes, wire(linkage_type, tail));
        let read = LinkageDescriptor::parse(&bytes).unwrap();
        assert_eq!(read.typed_data(), data);
        assert_eq!(read.try_to_bytes().unwrap(), bytes);
    }

    fn name(lang: &[u8; 3], text: &'static [u8]) -> PlatformName<'static> {
        PlatformName::new(LangCode::new(*lang), DvbText::new(text))
    }

    /// One value per branch of every layout, with the tail it stands for.
    fn cases() -> Vec<(u8, LinkageData<'static>, Vec<u8>)> {
        let mut nip = NativeIpLinkage::new(
            DvbText::new(b"op"),
            BootstrapType::CommercialOperator,
            &[0xEE],
        );
        nip.reserved_zero_future_use = ReservedZero::from_bits(0x15);
        let mut fonts = FontLinkage::new(vec![
            LinkedFont::new(true, 0x01),
            LinkedFont::new(false, 0x7F),
        ]);
        fonts.reserved_zero_future_use = &[0, 9];
        let mut ssu_scan = SsuScanLinkage::new(ScanTableType::Reserved(0x7E));
        ssu_scan.trailing = &[0xAB];
        let mut ip_scan = IpMacScanLinkage::bat(0x1234);
        ip_scan.trailing = &[0xCD];
        let mut other_scan = IpMacScanLinkage::nit();
        other_scan.table_type = ScanTableType::NotDefined;
        vec![
            (
                0x09,
                LinkageData::SsuService(SsuLinkage::new(vec![], &[])),
                vec![0],
            ),
            (
                0x09,
                LinkageData::SsuService(SsuLinkage::new(
                    vec![
                        SsuLinkageOui::new([0, 1, 0x5A], &[]),
                        SsuLinkageOui::new([2, 3, 4], &[5, 6]),
                    ],
                    &[7],
                )),
                vec![10, 0, 1, 0x5A, 0, 2, 3, 4, 2, 5, 6, 7],
            ),
            (
                0x0A,
                LinkageData::SsuScan(SsuScanLinkage::new(ScanTableType::Nit)),
                vec![1],
            ),
            (0x0A, LinkageData::SsuScan(ssu_scan), vec![0x7E, 0xAB]),
            (
                0x0B,
                LinkageData::IpMacNotification(IpMacLinkage::new(vec![], &[1, 2])),
                vec![0, 1, 2],
            ),
            (
                0x0B,
                LinkageData::IpMacNotification(IpMacLinkage::new(
                    vec![
                        IpMacPlatform::new(0x00_0102, vec![]),
                        IpMacPlatform::new(0xFF_FFFF, vec![name(b"eng", b"A"), name(b"fra", b"")]),
                    ],
                    &[],
                )),
                vec![
                    17, 0, 1, 2, 0, 0xFF, 0xFF, 0xFF, 9, b'e', b'n', b'g', 1, b'A', b'f', b'r',
                    b'a', 0,
                ],
            ),
            (
                0x0C,
                LinkageData::IpMacScan(IpMacScanLinkage::nit()),
                vec![1],
            ),
            (0x0C, LinkageData::IpMacScan(other_scan), vec![0]),
            (
                0x0C,
                LinkageData::IpMacScan(ip_scan),
                vec![2, 0x12, 0x34, 0xCD],
            ),
            (
                0x20,
                LinkageData::DownloadableFonts(fonts),
                vec![2, 0x81, 0x7F, 0, 9],
            ),
            (
                0x21,
                LinkageData::NativeIpBootstrap(NativeIpLinkage::new(
                    DvbText::new(b""),
                    BootstrapType::TechnicalOperator,
                    &[],
                )),
                vec![0, 0],
            ),
            (
                0x21,
                LinkageData::NativeIpBootstrap(nip),
                vec![2, b'o', b'p', 0x95, 0xEE],
            ),
            (0x80, LinkageData::UserDefined(&[1, 2, 3]), vec![1, 2, 3]),
        ]
    }

    #[test]
    fn round_trip_every_branch() {
        for (linkage_type, data, tail) in cases() {
            check(linkage_type, data, &tail);
        }
    }

    /// A tail cut anywhere, or with any byte replaced, never fails the
    /// descriptor and is always written back unchanged from its typed form.
    #[test]
    fn hostile_tails_keep_their_bytes() {
        for (linkage_type, _, tail) in cases() {
            for cut in 0..=tail.len() {
                rewrite(linkage_type, &tail[..cut]);
            }
            for i in 0..tail.len() {
                for v in [0x00, 0x01, 0x02, 0x7F, 0x80, 0xFF] {
                    let mut t = tail.clone();
                    t[i] = v;
                    rewrite(linkage_type, &t);
                }
            }
        }
        let empty = wire(0x09, &[]);
        let d = LinkageDescriptor::parse(&empty).unwrap();
        assert_eq!(d.typed_data(), LinkageData::None);
        let cut = wire(0x09, &[10, 0, 1]);
        let d = LinkageDescriptor::parse(&cut).unwrap();
        assert!(matches!(
            d.typed_data(),
            LinkageData::Unparsed {
                bytes: [10, 0, 1],
                error: Error::BufferTooShort(_)
            }
        ));
    }

    fn rewrite(linkage_type: u8, tail: &[u8]) {
        let bytes = wire(linkage_type, tail);
        let d = LinkageDescriptor::parse(&bytes).unwrap();
        assert_eq!(d.try_to_bytes().unwrap(), bytes);
        let typed = descriptor(linkage_type, d.typed_data());
        assert_eq!(typed.try_to_bytes().unwrap(), bytes);
    }

    #[test]
    fn changing_any_field_changes_the_bytes() {
        let ssu = |oui, selector, private| {
            SsuLinkage::new(vec![SsuLinkageOui::new(oui, selector)], private)
                .try_to_bytes()
                .unwrap()
        };
        let base = ssu([1, 2, 3], &[4], &[5]);
        assert_ne!(base, ssu([1, 2, 9], &[4], &[5]));
        assert_ne!(base, ssu([1, 2, 3], &[9], &[5]));
        assert_ne!(base, ssu([1, 2, 3], &[4], &[9]));

        let ip = |id, lang: &[u8; 3], text, private| {
            IpMacLinkage::new(
                vec![IpMacPlatform::new(id, vec![name(lang, text)])],
                private,
            )
            .try_to_bytes()
            .unwrap()
        };
        let base = ip(1, b"eng", b"a", &[5]);
        assert_ne!(base, ip(2, b"eng", b"a", &[5]));
        assert_ne!(base, ip(1, b"fra", b"a", &[5]));
        assert_ne!(base, ip(1, b"eng", b"b", &[5]));
        assert_ne!(base, ip(1, b"eng", b"a", &[6]));

        let font = |f| FontLinkage::new(vec![f]).try_to_bytes().unwrap();
        assert_ne!(
            font(LinkedFont::new(true, 1)),
            font(LinkedFont::new(false, 1))
        );
        assert_ne!(
            font(LinkedFont::new(true, 1)),
            font(LinkedFont::new(true, 2))
        );

        let nip = |n, b, p| {
            NativeIpLinkage::new(DvbText::new(n), b, p)
                .try_to_bytes()
                .unwrap()
        };
        let base = nip(b"a", BootstrapType::TechnicalOperator, &[1]);
        assert_ne!(base, nip(b"b", BootstrapType::TechnicalOperator, &[1]));
        assert_ne!(base, nip(b"a", BootstrapType::CommercialOperator, &[1]));
        assert_ne!(base, nip(b"a", BootstrapType::TechnicalOperator, &[2]));

        assert_ne!(
            IpMacScanLinkage::bat(1).try_to_bytes().unwrap(),
            IpMacScanLinkage::bat(2).try_to_bytes().unwrap()
        );
    }

    #[test]
    fn values_the_syntax_cannot_carry_are_refused() {
        let mut nit = IpMacScanLinkage::nit();
        nit.bouquet_id = Some(1);
        assert!(matches!(nit.try_to_bytes(), Err(Error::InvalidField(_))));
        let mut bat = IpMacScanLinkage::bat(1);
        bat.bouquet_id = None;
        assert!(matches!(bat.try_to_bytes(), Err(Error::InvalidField(_))));
        assert!(matches!(
            FontLinkage::new(vec![LinkedFont::new(false, 0x80)]).try_to_bytes(),
            Err(Error::FieldOverflow(_))
        ));
        assert!(matches!(
            IpMacLinkage::new(vec![IpMacPlatform::new(0x0100_0000, vec![])], &[]).try_to_bytes(),
            Err(Error::FieldOverflow(_))
        ));
        let long = [0u8; 256];
        assert!(matches!(
            SsuLinkage::new(vec![SsuLinkageOui::new([0; 3], &long)], &[]).try_to_bytes(),
            Err(Error::FieldOverflow(_))
        ));
    }

    #[test]
    fn scan_table_type_full_range_round_trip() {
        for b in 0..=u8::MAX {
            assert_eq!(ScanTableType::from_u8(b).to_u8(), b);
        }
    }

    /// Code written against 17.4 matches the raw variant for these types.
    #[test]
    #[expect(deprecated)]
    fn parsing_still_yields_the_deprecated_raw_variant() {
        let bytes = wire(0x09, &[4, 0, 1, 0x5A, 0]);
        let d = LinkageDescriptor::parse(&bytes).unwrap();
        assert_eq!(d.linkage_data, LinkageData::Other(&[4, 0, 1, 0x5A, 0]));
        assert!(d.private_data.is_empty());
    }

    #[cfg(feature = "serde")]
    #[test]
    fn json_carries_the_typed_data_beside_the_bytes() {
        let bytes = wire(0x0C, &[2, 0x12, 0x34]);
        let json = serde_json::to_value(LinkageDescriptor::parse(&bytes).unwrap()).unwrap();
        assert_eq!(json["linkage_data"]["Other"][0], 2);
        assert_eq!(json["typed_data"]["IpMacScan"]["bouquet_id"], 0x1234);
        let cut = wire(0x0C, &[2, 0x12]);
        let json = serde_json::to_value(LinkageDescriptor::parse(&cut).unwrap()).unwrap();
        assert!(json["typed_data"]["Unparsed"]["error"].is_string());
        let epg = wire(0x02, &[1]);
        let json = serde_json::to_value(LinkageDescriptor::parse(&epg).unwrap()).unwrap();
        assert!(json.get("typed_data").is_none());
    }
}
