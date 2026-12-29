//! Module Link Descriptor — ETSI EN 301 192 V1.7.1 §10.2.5, Table 53
//! (data-carousel tag 0x04). PDF p.66, transcribed in
//! `private/specs-verified/dvb/dvb-si/descriptors/en_301_192/53-*.md`, verified against the rendered page.
//!
//! Chains modules into one piece of data: `position`(8) and the `module_id`(16)
//! of the next module (ignored for the last one). [`LinkPosition`] is shared
//! with the group-link descriptor (§10.2.9, same value coding).

use crate::descriptors::{descriptor_body, write_descriptor_header};
use crate::error::{Error, Result};
use broadcast_core::len::need_out;
use broadcast_core::{Parse, Serialize};

/// Descriptor tag for module_link_descriptor (data-carousel namespace).
pub const TAG: u8 = 0x04;
const HEADER_LEN: usize = 2;
const BODY_LEN: usize = 3;
/// Offset of `moduleId` in the descriptor body.
const MODULE_ID_OFFSET: usize = 1;

broadcast_common::spec_enum! {
    /// `position` of a module / group description in its chain
    /// (EN 301 192 §10.2.5 / §10.2.9).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize))]
    #[non_exhaustive]
    pub enum LinkPosition: u8 = pub from_u8 / pub to_u8 {
        /// first of the list.
        0x00 => First "first",
        /// an intermediate entry.
        0x01 => Intermediate "intermediate",
        /// last of the list.
        0x02 => Last "last",
        _ => Reserved,
    }
}

/// Module Link Descriptor (carousel tag 0x04).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ModuleLinkDescriptor {
    /// `position` of this module in the chain.
    pub position: LinkPosition,
    /// `module_id` of the next module in the list; ignored for the last one.
    pub module_id: u16,
}

impl<'a> Parse<'a> for ModuleLinkDescriptor {
    type Error = crate::error::Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = descriptor_body(
            bytes,
            TAG,
            "ModuleLinkDescriptor",
            "unexpected tag for module_link_descriptor",
        )?;
        if body.len() != BODY_LEN {
            return Err(Error::InvalidDescriptor {
                tag: TAG,
                reason: "module_link_descriptor body must be 3 bytes",
            });
        }
        Ok(Self {
            position: LinkPosition::from_u8(body[0]),
            module_id: crate::wire::be_u16(body, MODULE_ID_OFFSET, "module_id")?,
        })
    }
}

impl Serialize for ModuleLinkDescriptor {
    type Error = crate::error::Error;
    fn serialized_len(&self) -> usize {
        HEADER_LEN + BODY_LEN
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "ModuleLinkDescriptor")?;
        write_descriptor_header(buf, TAG, BODY_LEN)?;
        buf[HEADER_LEN] = self.position.to_u8();
        buf[HEADER_LEN + MODULE_ID_OFFSET..HEADER_LEN + BODY_LEN]
            .copy_from_slice(&self.module_id.to_be_bytes());
        Ok(len)
    }
}

impl crate::traits::DescriptorDef<'_> for ModuleLinkDescriptor {
    const TAG: u8 = TAG;
    const NAME: &'static str = "MODULE_LINK";
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_round_trip_each_position() {
        for (pos, p) in [
            (0u8, LinkPosition::First),
            (1, LinkPosition::Intermediate),
            (2, LinkPosition::Last),
            (7, LinkPosition::Reserved(7)),
        ] {
            let bytes = [TAG, 3, pos, 0x12, 0x34];
            let d = ModuleLinkDescriptor::parse(&bytes).unwrap();
            assert_eq!(d.position, p);
            assert_eq!(d.module_id, 0x1234);
            let mut out = [0u8; 5];
            d.serialize_into(&mut out).unwrap();
            assert_eq!(out, bytes);
        }
    }

    #[test]
    fn wrong_length_rejected() {
        assert!(matches!(
            &(ModuleLinkDescriptor::parse(&[TAG, 2, 0, 0])),
            Err(crate::error::Error::InvalidDescriptor { .. })
        ));
        assert!(matches!(
            ModuleLinkDescriptor::parse(&[TAG, 4, 0, 0, 0, 0]),
            Err(Error::InvalidDescriptor { .. })
        ));
        assert!(matches!(
            &(ModuleLinkDescriptor::parse(&[TAG, 3, 0, 0])),
            Err(crate::error::Error::BufferTooShort(..))
        ));
    }
}
