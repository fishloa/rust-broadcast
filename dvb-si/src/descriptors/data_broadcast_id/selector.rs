//! `id_selector_byte` contents of a `data_broadcast_id_descriptor` (tag 0x66)
//! beside the software update selector of TS 102 006:
//!
//! - `data_broadcast_id` 0x000B: [`IpMacNotificationInfo`], ETSI EN 301 192
//!   V1.7.1 §8.3.1, Table 12 (checked against a real capture);
//! - `data_broadcast_id` 0x00F0 and 0x00F1: a list of
//!   [`AutostartApplicationType`], ETSI TS 102 809 V1.3.1 §5.3.5.2.2, Table 19
//!   (0x00F0 checked against a real capture).

use crate::descriptors::data_broadcast::{
    APPLICATION_TYPE_RESERVED_BITS, read_application_type, write_application_type,
};
use crate::error::{Error, Result};
use crate::tables::ait::ApplicationType;
use crate::tables::int::IntActionType;
use crate::wire::{U16_LEN, sized_run};
use alloc::vec::Vec;
use broadcast_core::len::{fit_mask, fit_u8, need_out};
use broadcast_core::reserved::ReservedOnes;
use broadcast_core::wire::{Reader, Writer};
use broadcast_core::{Parse, Serialize};

const LENGTH_LEN: usize = 1;
/// Bytes of one platform entry: `platform_id`, `action_type` and the version
/// byte.
const PLATFORM_ENTRY_LEN: usize = 5;
const INT_VERSIONING_FLAG_MASK: u8 = 0x20;
const INT_VERSION_MASK: u8 = 0x1F;
/// Width of the `reserved` ahead of `INT_versioning_flag` (2 bits).
pub const INT_VERSION_RESERVED_BITS: u32 = 2;
const INT_VERSION_RESERVED_SHIFT: u8 = 6;

/// One INT sub-table announced by an [`IpMacNotificationInfo`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct IntSubTable {
    /// `platform_id` (24 bits; allocated in TS 101 162).
    pub platform_id: u32,
    /// `action_type` of the INT sub-table.
    pub action_type: IntActionType,
    /// `reserved` (2 bits), preserved verbatim. EN 301 192 states no value; a
    /// built entry writes ones, as the real capture does.
    pub reserved: ReservedOnes<INT_VERSION_RESERVED_BITS>,
    /// `INT_versioning_flag`: `version` follows the INT's `version_number`.
    pub versioned: bool,
    /// `INT_version` (5 bits); carries no information unless `versioned`.
    pub version: u8,
}

impl IntSubTable {
    /// The sub-table of `platform_id` at `version`, or without version
    /// information.
    #[must_use]
    pub const fn new(platform_id: u32, action_type: IntActionType, version: Option<u8>) -> Self {
        let (versioned, version) = match version {
            Some(version) => (true, version),
            None => (false, 0),
        };
        Self {
            platform_id,
            action_type,
            reserved: ReservedOnes::<INT_VERSION_RESERVED_BITS>::FILL,
            versioned,
            version,
        }
    }
}

/// `IP/MAC_notification_info()` (`data_broadcast_id` 0x000B) — EN 301 192
/// Table 12.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct IpMacNotificationInfo<'a> {
    /// The INT sub-tables on the elementary stream, in wire order.
    pub sub_tables: Vec<IntSubTable>,
    /// `private_data_byte` run after the loop.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub private_data: &'a [u8],
}

impl<'a> IpMacNotificationInfo<'a> {
    /// Build from the sub-table loop and the private bytes after it.
    #[must_use]
    pub const fn new(sub_tables: Vec<IntSubTable>, private_data: &'a [u8]) -> Self {
        Self {
            sub_tables,
            private_data,
        }
    }
}

impl<'a> Parse<'a> for IpMacNotificationInfo<'a> {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let mut r = Reader::new(bytes);
        let mut entries = sized_run(&mut r, "platform_id_data_length", "platform_id loop")?;
        let mut sub_tables = Vec::new();
        while entries.remaining() > 0 {
            let platform_id = entries.u24("platform_id")?;
            let action_type = IntActionType::from_u8(entries.u8("action_type")?);
            let version_byte = entries.u8("INT_version")?;
            sub_tables.push(IntSubTable {
                platform_id,
                action_type,
                reserved: ReservedOnes::from_bits(u64::from(
                    version_byte >> INT_VERSION_RESERVED_SHIFT,
                )),
                versioned: version_byte & INT_VERSIONING_FLAG_MASK != 0,
                version: version_byte & INT_VERSION_MASK,
            });
        }
        Ok(Self {
            sub_tables,
            private_data: r.rest(),
        })
    }
}

impl Serialize for IpMacNotificationInfo<'_> {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        LENGTH_LEN + self.sub_tables.len() * PLATFORM_ENTRY_LEN + self.private_data.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        need_out(buf, self.serialized_len(), "IpMacNotificationInfo")?;
        let mut w = Writer::new(buf);
        w.u8(
            fit_u8(
                self.sub_tables.len() * PLATFORM_ENTRY_LEN,
                "platform_id_data_length",
            )?,
            "platform_id_data_length",
        )?;
        for t in &self.sub_tables {
            w.u24::<Error>(t.platform_id, "platform_id")?;
            w.u8(t.action_type.to_u8(), "action_type")?;
            let flag = if t.versioned {
                INT_VERSIONING_FLAG_MASK
            } else {
                0
            };
            w.u8(
                ((t.reserved.get() as u8) << INT_VERSION_RESERVED_SHIFT)
                    | flag
                    | fit_mask(t.version, INT_VERSION_MASK, "INT_version")?,
                "INT_version",
            )?;
        }
        w.bytes(self.private_data, "private_data_byte")?;
        Ok(w.position())
    }
}

/// One application type whose autostart applications the data broadcast may
/// carry — TS 102 809 Table 19.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct AutostartApplicationType {
    /// `reserved_future_use` (1 bit, one), preserved verbatim.
    pub reserved_future_use: ReservedOnes<APPLICATION_TYPE_RESERVED_BITS>,
    /// `application_type` (15 bits).
    pub application_type: ApplicationType,
}

impl AutostartApplicationType {
    /// Bytes of one entry.
    pub(super) const LEN: usize = U16_LEN;

    /// An entry with the reserved bit at one.
    #[must_use]
    pub const fn new(application_type: ApplicationType) -> Self {
        Self {
            reserved_future_use: ReservedOnes::<APPLICATION_TYPE_RESERVED_BITS>::FILL,
            application_type,
        }
    }

    pub(super) fn read_all(bytes: &[u8]) -> Result<Vec<Self>> {
        let mut r = Reader::new(bytes);
        let mut types = Vec::new();
        while r.remaining() > 0 {
            let (reserved_future_use, application_type) = read_application_type(&mut r)?;
            types.push(Self {
                reserved_future_use,
                application_type,
            });
        }
        Ok(types)
    }

    pub(super) fn write_all(types: &[Self], buf: &mut [u8]) -> Result<usize> {
        need_out(buf, types.len() * Self::LEN, "AutostartApplicationType")?;
        let mut w = Writer::new(buf);
        for t in types {
            write_application_type(&mut w, t.reserved_future_use, t.application_type)?;
        }
        Ok(w.position())
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        DATA_BROADCAST_ID_HBBTV, DATA_BROADCAST_ID_INT, DATA_BROADCAST_ID_MHP_MPE,
        DATA_BROADCAST_ID_MHP_OBJECT_CAROUSEL, DATA_BROADCAST_ID_SSU, DataBroadcastIdDescriptor,
        IdSelector, SsuIdSelector, SsuOuiEntry, TAG, UpdateType,
    };
    use super::*;
    use alloc::vec;

    fn wire(id: u16, selector: &[u8]) -> Vec<u8> {
        let mut v = vec![TAG, 2 + selector.len() as u8];
        v.extend_from_slice(&id.to_be_bytes());
        v.extend_from_slice(selector);
        v
    }

    fn cases() -> Vec<(u16, IdSelector<'static>, Vec<u8>)> {
        let versioned = IntSubTable::new(4, IntActionType::IpMacStreamLocation, Some(6));
        let mut odd = IntSubTable::new(0xFF_FFFF, IntActionType::DvbReserved(9), None);
        odd.version = 0x1F;
        odd.reserved = ReservedOnes::from_bits(0);
        let mut zero_bit = AutostartApplicationType::new(ApplicationType::DvbJ);
        zero_bit.reserved_future_use = ReservedOnes::from_bits(0);
        let types = vec![
            zero_bit,
            AutostartApplicationType::new(ApplicationType::HbbTv),
        ];
        vec![
            (
                DATA_BROADCAST_ID_INT,
                IdSelector::IpMacNotification(IpMacNotificationInfo::new(vec![versioned], &[])),
                vec![5, 0, 0, 4, 1, 0xE6],
            ),
            (
                DATA_BROADCAST_ID_INT,
                IdSelector::IpMacNotification(IpMacNotificationInfo::new(
                    vec![odd, versioned],
                    &[7, 8],
                )),
                vec![10, 0xFF, 0xFF, 0xFF, 9, 0x1F, 0, 0, 4, 1, 0xE6, 7, 8],
            ),
            (
                DATA_BROADCAST_ID_MHP_OBJECT_CAROUSEL,
                IdSelector::ApplicationTypes(types.clone()),
                vec![0, 1, 0x80, 0x10],
            ),
            (
                DATA_BROADCAST_ID_MHP_MPE,
                IdSelector::ApplicationTypes(types),
                vec![0, 1, 0x80, 0x10],
            ),
            (
                DATA_BROADCAST_ID_MHP_OBJECT_CAROUSEL,
                IdSelector::ApplicationTypes(vec![]),
                vec![],
            ),
            (
                DATA_BROADCAST_ID_SSU,
                IdSelector::Ssu(SsuIdSelector {
                    oui_entries: vec![SsuOuiEntry::new(
                        [0, 1, 0x5A],
                        UpdateType::UntCarousel,
                        true,
                        3,
                        &[1],
                    )],
                    private_data: &[2],
                }),
                vec![7, 0, 1, 0x5A, 0xF2, 0xE3, 1, 1, 2],
            ),
            (
                DATA_BROADCAST_ID_HBBTV,
                IdSelector::Raw(&[0x80, 0x10]),
                vec![0x80, 0x10],
            ),
        ]
    }

    #[test]
    fn round_trip_every_branch() {
        for (id, selector, bytes) in cases() {
            let mut storage = vec![0xFF];
            let d = DataBroadcastIdDescriptor::with_selector(id, &selector, &mut storage).unwrap();
            assert_eq!(d.typed_selector(), selector, "{id:#06x}");
            let wire = wire(id, &bytes);
            assert_eq!(d.try_to_bytes().unwrap(), wire, "{id:#06x}");
            assert_eq!(DataBroadcastIdDescriptor::parse(&wire).unwrap(), d);
        }
    }

    #[test]
    fn hostile_selectors_keep_their_bytes() {
        let rewrite = |id: u16, selector: &[u8]| {
            let wire = wire(id, selector);
            let d = DataBroadcastIdDescriptor::parse(&wire).unwrap();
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
            IdSelector::read(DATA_BROADCAST_ID_MHP_OBJECT_CAROUSEL, &[0, 1, 2]),
            IdSelector::Unparsed {
                bytes: [0, 1, 2],
                ..
            }
        ));
    }

    #[test]
    fn changing_any_field_changes_the_bytes() {
        let bytes = |change: fn(&mut IntSubTable)| {
            let mut t = IntSubTable::new(4, IntActionType::IpMacStreamLocation, Some(6));
            change(&mut t);
            IpMacNotificationInfo::new(vec![t], &[])
                .try_to_bytes()
                .unwrap()
        };
        let base = bytes(|_| {});
        let changes: [fn(&mut IntSubTable); 5] = [
            |t| t.platform_id = 5,
            |t| t.action_type = IntActionType::Reserved,
            |t| t.reserved = ReservedOnes::from_bits(0),
            |t| t.versioned = false,
            |t| t.version = 7,
        ];
        for (i, change) in changes.into_iter().enumerate() {
            assert_ne!(bytes(change), base, "change {i}");
        }
        let types = |t| {
            IdSelector::ApplicationTypes(vec![t])
                .try_to_bytes()
                .unwrap()
        };
        let hbbtv = AutostartApplicationType::new(ApplicationType::HbbTv);
        let mut zero_bit = hbbtv;
        zero_bit.reserved_future_use = ReservedOnes::from_bits(0);
        assert_ne!(types(hbbtv), types(zero_bit));
        assert_ne!(
            types(hbbtv),
            types(AutostartApplicationType::new(ApplicationType::DvbJ))
        );
    }

    #[test]
    fn values_the_syntax_cannot_carry_are_refused() {
        let version = IntSubTable::new(4, IntActionType::Reserved, Some(32));
        assert!(matches!(
            IpMacNotificationInfo::new(vec![version], &[]).try_to_bytes(),
            Err(Error::FieldOverflow(_))
        ));
        let id = IntSubTable::new(0x0100_0000, IntActionType::Reserved, None);
        assert!(matches!(
            IpMacNotificationInfo::new(vec![id], &[]).try_to_bytes(),
            Err(Error::FieldOverflow(_))
        ));
    }

    /// Code written against 17.4 sees the bytes of these ids in `Raw`.
    #[test]
    #[expect(deprecated)]
    fn the_deprecated_reading_is_unchanged() {
        let bytes = wire(DATA_BROADCAST_ID_INT, &[5, 0, 0, 4, 1, 0xE6]);
        let d = DataBroadcastIdDescriptor::parse(&bytes).unwrap();
        assert_eq!(d.id_selector, [5, 0, 0, 4, 1, 0xE6]);
        assert_eq!(
            d.id_selector_decoded().unwrap(),
            IdSelector::Raw(d.id_selector)
        );
        let cut = wire(DATA_BROADCAST_ID_SSU, &[9]);
        let d = DataBroadcastIdDescriptor::parse(&cut).unwrap();
        assert!(d.id_selector_decoded().is_err());
        assert!(matches!(d.typed_selector(), IdSelector::Unparsed { .. }));
    }

    #[cfg(feature = "serde")]
    #[test]
    fn json_carries_the_typed_selector_beside_the_bytes() {
        let bytes = wire(DATA_BROADCAST_ID_MHP_OBJECT_CAROUSEL, &[0, 1]);
        let json = serde_json::to_value(DataBroadcastIdDescriptor::parse(&bytes).unwrap()).unwrap();
        assert_eq!(json["id_selector"][1], 1);
        assert_eq!(
            json["typed_selector"]["ApplicationTypes"][0]["application_type"],
            "DvbJ"
        );
        let bytes = wire(DATA_BROADCAST_ID_HBBTV, &[]);
        let json = serde_json::to_value(DataBroadcastIdDescriptor::parse(&bytes).unwrap()).unwrap();
        assert!(json.get("typed_selector").is_none());
    }
}
