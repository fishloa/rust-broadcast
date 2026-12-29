//! Transport profile descriptor — Rec. ITU-T H.222.0 (08/2023) | ISO/IEC
//! 13818-1:2023 §2.6.93–2.6.94, Tables 2-111/2-112 (tag 0x37); syntax in
//! `private/specs-verified/dvb/dvb-si/descriptors/iso_13818_1/33-37-mvc-operation-point-stereoscopic-and-transport-profile-descriptors.md`.
//!
//! ```text
//! transport_profile(8) { private_data(8) }*
//! ```

use crate::bit_io::impl_h222_descriptor;
use crate::error::{Error, Result};
use alloc::vec::Vec;

/// Descriptor tag of `Transport_profile_descriptor` (Table 2-45: 55).
pub const TAG: u8 = 0x37;

broadcast_core::spec_enum! {
    /// `transport_profile` (Table 2-112).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize))]
    #[non_exhaustive]
    pub enum TransportProfile: u8 {
        0x00 => Unspecified "unspecified",
        0x01 => Complete "complete profile",
        0x02 => Adaptive "adaptive profile",
        0x03..=0x0E => Reserved "reserved",
        _ => UserPrivate "user_private",
    }
}

/// `Transport_profile_descriptor()` — Table 2-111.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "yoke", derive(yoke::Yokeable))]
#[non_exhaustive]
pub struct TransportProfileDescriptor {
    /// `transport_profile` (Table 2-112).
    pub transport_profile: TransportProfile,
    /// `private_data` bytes (private by definition: user-private profiles may
    /// identify themselves with a registration descriptor).
    pub private_data: Vec<u8>,
}

impl TransportProfileDescriptor {
    /// Build a descriptor with no private data.
    #[must_use]
    pub fn new(transport_profile: TransportProfile) -> Self {
        Self {
            transport_profile,
            private_data: Vec::new(),
        }
    }

    fn parse_body(body: &[u8]) -> Result<Self> {
        let (&profile, rest) = body.split_first().ok_or(Error::BufferTooShort(
            broadcast_core::error::BufferTooShort::new(1, 0, "TransportProfileDescriptor"),
        ))?;
        Ok(Self {
            transport_profile: TransportProfile::from_u8(profile),
            private_data: rest.to_vec(),
        })
    }

    fn write_body(&self) -> Result<Vec<u8>> {
        let mut v = Vec::with_capacity(1 + self.private_data.len());
        v.push(self.transport_profile.to_u8());
        v.extend_from_slice(&self.private_data);
        Ok(v)
    }
}

impl_h222_descriptor!(
    TransportProfileDescriptor,
    TAG,
    "TransportProfileDescriptor",
    "TRANSPORT_PROFILE"
);

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;
    use alloc::vec;
    use broadcast_core::{Parse, Serialize};

    #[test]
    fn profiles_and_private_data() {
        for (b, p) in [
            (0u8, TransportProfile::Unspecified),
            (1, TransportProfile::Complete),
            (2, TransportProfile::Adaptive),
            (0x0E, TransportProfile::Reserved(0x0E)),
            (0x0F, TransportProfile::UserPrivate(0x0F)),
        ] {
            let bytes = [TAG, 3, b, 0xDE, 0xAD];
            let d = TransportProfileDescriptor::parse(&bytes).unwrap();
            assert_eq!(d.transport_profile, p);
            assert_eq!(d.private_data, [0xDE, 0xAD]);
            let mut out = vec![0u8; d.serialized_len()];
            d.serialize_into(&mut out).unwrap();
            assert_eq!(out, bytes);
        }
        assert!(matches!(
            TransportProfileDescriptor::parse(&[TAG, 0]),
            Err(Error::BufferTooShort(..))
        ));
        let mut d = TransportProfileDescriptor::new(TransportProfile::Complete);
        d.private_data = vec![0; 255];
        assert!(matches!(
            &(d.serialize_into(&mut [0u8; 300])),
            Err(crate::error::Error::FieldOverflow(_))
        ));
    }

    #[test]
    fn labels_match_table_2_112() {
        assert_eq!(TransportProfile::Unspecified.name(), "unspecified");
        assert_eq!(TransportProfile::Complete.name(), "complete profile");
        assert_eq!(TransportProfile::Adaptive.name(), "adaptive profile");
        assert_eq!(TransportProfile::Reserved(0x0E).name(), "reserved");
        assert_eq!(TransportProfile::UserPrivate(0x0F).name(), "user_private");
        assert_eq!(
            TransportProfile::Reserved(0x0E).to_string(),
            "reserved(0x0E)"
        );
        assert_eq!(
            TransportProfile::UserPrivate(0x0F).to_string(),
            "user_private(0x0F)"
        );
    }
}
