//! Service Descriptor — ETSI EN 300 468 §6.2.33 (tag 0x48).
//!
//! Carried inside SDT. Provides the provider and service name plus a
//! service_type byte classifying the service (TV SD, TV HD, radio, data, …).

use super::descriptor_body;
use crate::error::{Error, Result};
use crate::text::DvbText;
use alloc::vec::Vec;
use broadcast_core::len::need_out;
use broadcast_core::{Parse, Serialize};

/// Descriptor tag for service_descriptor.
pub const TAG: u8 = 0x48;
const HEADER_LEN: usize = 2;
/// Offset of `service_type` in the body.
const SERVICE_TYPE_OFFSET: usize = 0;
/// Offset of `service_provider_name_length` in the body.
const PROVIDER_NAME_LENGTH_OFFSET: usize = 1;
/// Offset of `service_provider_name_char`s in the body.
const PROVIDER_NAME_START: usize = 2;

broadcast_common::spec_enum! {
    /// Service type — ETSI EN 300 468 Table 89.
    ///
    /// # Examples
    /// ```
    /// use dvb_si::descriptors::service::ServiceType;
    ///
    /// assert_eq!(ServiceType::from_u8(0x01).name(), "digital television service");
    /// assert_eq!(ServiceType::from_u8(0x19).to_u8(), 0x19); // advanced-codec HD, lossless
    /// ```
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize))]
    #[non_exhaustive]
    pub enum ServiceType: u8 = pub from_u8 / pub to_u8 / name(self) {
        0x01 => DigitalTelevision "digital television service",
        0x02 => DigitalRadioSound "digital radio sound service",
        0x03 => Teletext "teletext service",
        0x04 => NvodReference "NVOD reference service",
        0x05 => NvodTimeShifted "NVOD time-shifted service",
        0x06 => Mosaic "mosaic service",
        0x07 => FmRadio "FM radio service",
        0x08 => DvbSrm "DVB SRM service",
        0x0A => AdvancedCodecDigitalRadio "advanced codec digital radio sound service",
        0x0B => AvcMosaic "H.264/AVC mosaic service",
        0x0C => DataBroadcast "data broadcast service",
        0x0E => RcsMap "RCS Map",
        0x0F => RcsFls "RCS FLS",
        0x10 => Mhp "DVB MHP service",
        0x11 => HdDigitalTelevision "HD digital television service",
        0x16 => AvcSdDigitalTelevision "H.264/AVC SD digital television service",
        0x17 => AvcSdNvodTimeShifted "H.264/AVC SD NVOD time-shifted service",
        0x18 => AvcSdNvodReference "H.264/AVC SD NVOD reference service",
        0x19 => AvcHdDigitalTelevision "H.264/AVC HD digital television service",
        0x1A => AvcHdNvodTimeShifted "H.264/AVC HD NVOD time-shifted service",
        0x1B => AvcHdNvodReference "H.264/AVC HD NVOD reference service",
        0x1C => AvcFrameCompatiblePlanoStereoscopicHd "H.264/AVC frame compatible plano-stereoscopic HD digital television service",
        0x1D => AvcFrameCompatiblePlanoStereoscopicHdNvodTimeShifted "H.264/AVC frame compatible plano-stereoscopic HD NVOD time-shifted service",
        0x1E => AvcFrameCompatiblePlanoStereoscopicHdNvodReference "H.264/AVC frame compatible plano-stereoscopic HD NVOD reference service",
        0x1F => HevcDigitalTelevision "HEVC digital television service",
        0x20 => HevcUhdDigitalTelevision "HEVC UHD digital television service",
        0x21 => VvcDigitalTelevision "VVC digital television service",
        0x22 => Avs3DigitalTelevision "AVS3 digital television service",
        _ => Reserved,
    }
}

/// Service Descriptor.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "yoke", derive(yoke::Yokeable))]
pub struct ServiceDescriptor<'a> {
    /// service_type byte (ETSI Table 89).
    pub service_type: ServiceType,
    /// DVB Annex-A encoded provider name.
    pub provider_name: DvbText<'a>,
    /// DVB Annex-A encoded service name.
    pub service_name: DvbText<'a>,
    /// Bytes after `service_name` inside the declared descriptor length.
    /// EN 300 468 Table 86 defines none (a non-conformant sender appended
    /// them); parse is tolerant and keeps them here so the descriptor
    /// re-serializes byte-identically. Empty for a conformant descriptor.
    pub trailing: Vec<u8>,
}

impl<'a> Parse<'a> for ServiceDescriptor<'a> {
    type Error = crate::error::Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = descriptor_body(
            bytes,
            TAG,
            "ServiceDescriptor",
            "unexpected tag for service_descriptor",
        )?;
        if body.len() < PROVIDER_NAME_START + 1 {
            return Err(Error::InvalidDescriptor {
                tag: TAG,
                reason: "service_descriptor body too short for service_type + two length fields",
            });
        }
        let service_type = ServiceType::from_u8(body[SERVICE_TYPE_OFFSET]);
        let provider_len = body[PROVIDER_NAME_LENGTH_OFFSET] as usize;
        let provider_end = PROVIDER_NAME_START + provider_len;
        if provider_end + 1 > body.len() {
            return Err(Error::InvalidDescriptor {
                tag: TAG,
                reason: "service_provider_name_length runs past descriptor end",
            });
        }
        let provider_name = DvbText::new(&body[PROVIDER_NAME_START..provider_end]);
        let service_len = body[provider_end] as usize;
        let service_end = provider_end + 1 + service_len;
        if service_end > body.len() {
            return Err(Error::InvalidDescriptor {
                tag: TAG,
                reason: "service_name_length runs past descriptor end",
            });
        }
        let service_name = DvbText::new(&body[provider_end + 1..service_end]);
        Ok(Self {
            service_type,
            provider_name,
            service_name,
            trailing: body[service_end..].to_vec(),
        })
    }
}

impl Serialize for ServiceDescriptor<'_> {
    type Error = crate::error::Error;
    fn serialized_len(&self) -> usize {
        HEADER_LEN
            + 1
            + 1
            + self.provider_name.len()
            + 1
            + self.service_name.len()
            + self.trailing.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "ServiceDescriptor")?;
        crate::descriptors::write_descriptor_header(buf, TAG, len - HEADER_LEN)?;
        buf[HEADER_LEN + SERVICE_TYPE_OFFSET] = self.service_type.to_u8();
        buf[HEADER_LEN + PROVIDER_NAME_LENGTH_OFFSET] =
            broadcast_core::len::fit_u8(self.provider_name.len(), "provider_name_length")?;
        let p_start = HEADER_LEN + PROVIDER_NAME_START;
        let p_end = p_start + self.provider_name.len();
        buf[p_start..p_end].copy_from_slice(self.provider_name.raw());
        buf[p_end] = broadcast_core::len::fit_u8(self.service_name.len(), "service_name_length")?;
        let s_start = p_end + 1;
        buf[s_start..s_start + self.service_name.len()].copy_from_slice(self.service_name.raw());
        let t_start = s_start + self.service_name.len();
        buf[t_start..t_start + self.trailing.len()].copy_from_slice(&self.trailing);
        Ok(len)
    }
}
impl<'a> crate::traits::DescriptorDef<'a> for ServiceDescriptor<'a> {
    const TAG: u8 = TAG;
    const NAME: &'static str = "SERVICE";
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn parse_extracts_all_fields() {
        // service_type=1 (DigitalTelevision), provider="EUTE", service="TF1"
        let bytes = [
            TAG, 10, 0x01, 4, b'E', b'U', b'T', b'E', 3, b'T', b'F', b'1',
        ];
        let d = ServiceDescriptor::parse(&bytes).unwrap();
        assert_eq!(d.service_type, ServiceType::DigitalTelevision);
        assert_eq!(d.provider_name.raw(), b"EUTE");
        assert_eq!(d.service_name.raw(), b"TF1");
    }

    #[test]
    fn parse_rejects_wrong_tag() {
        let err = ServiceDescriptor::parse(&[0x49, 0]).unwrap_err();
        assert!(matches!(err, Error::InvalidDescriptor { tag: 0x49, .. }));
    }

    #[test]
    fn parse_rejects_short_header() {
        let err = ServiceDescriptor::parse(&[TAG]).unwrap_err();
        assert!(matches!(err, Error::BufferTooShort(..)));
    }

    #[test]
    fn parse_rejects_truncated_body() {
        let err = ServiceDescriptor::parse(&[TAG, 5, 0x01, 0xFF]).unwrap_err();
        assert!(matches!(err, Error::BufferTooShort(..)));
    }

    #[test]
    fn parse_rejects_provider_length_overrun() {
        // provider_len says 100 but descriptor body only 5 bytes.
        let bytes = [TAG, 5, 0x01, 100, b'A', b'B', b'C'];
        let err = ServiceDescriptor::parse(&bytes).unwrap_err();
        assert!(matches!(err, Error::InvalidDescriptor { .. }));
    }

    #[test]
    fn empty_provider_and_service_names_valid() {
        let bytes = [TAG, 3, 0x01, 0, 0];
        let d = ServiceDescriptor::parse(&bytes).unwrap();
        assert_eq!(d.service_type, ServiceType::DigitalTelevision);
        assert!(d.provider_name.raw().is_empty());
        assert!(d.service_name.raw().is_empty());
    }

    #[test]
    fn serialize_round_trip() {
        let d = ServiceDescriptor {
            service_type: ServiceType::AvcHdDigitalTelevision,
            provider_name: DvbText::new(b"BBC"),
            service_name: DvbText::new(b"BBC ONE HD"),
            trailing: Vec::new(),
        };
        let mut buf = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut buf).unwrap();
        let re = ServiceDescriptor::parse(&buf).unwrap();
        assert_eq!(d, re);
    }

    #[test]
    fn descriptor_length_matches_payload() {
        let d = ServiceDescriptor {
            service_type: ServiceType::DigitalTelevision,
            provider_name: DvbText::new(b"AA"),
            service_name: DvbText::new(b"BBB"),
            trailing: Vec::new(),
        };
        // 1 (type) + 1 (p_len) + 2 (p) + 1 (s_len) + 3 (s) = 8
        assert_eq!(d.serialized_len() - 2, 8);
    }

    #[test]
    fn service_type_full_range_round_trip() {
        for b in 0..=0xFF_u8 {
            let st = ServiceType::from_u8(b);
            assert_eq!(st.to_u8(), b, "round-trip failed for byte 0x{b:02X}");
        }
    }

    #[test]
    fn service_type_name_for_known() {
        assert_eq!(
            ServiceType::DigitalTelevision.name(),
            "digital television service"
        );
        assert_eq!(
            ServiceType::HevcDigitalTelevision.name(),
            "HEVC digital television service"
        );
        assert_eq!(
            ServiceType::HevcUhdDigitalTelevision.name(),
            "HEVC UHD digital television service"
        );
        assert_eq!(ServiceType::HevcUhdDigitalTelevision.to_u8(), 0x20);
        assert_eq!(
            ServiceType::from_u8(0x20),
            ServiceType::HevcUhdDigitalTelevision
        );
        assert_eq!(ServiceType::Reserved(0x55).name(), "reserved");
    }
}
