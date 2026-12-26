//! The body of an `OBU_METADATA` (AV1 §5.8, §6.7): the HDR content light
//! level, the HDR mastering display colour volume and the ITU-T T.35
//! registered payload that carries HDR10+.
//!
//! Spec: AV1 Bitstream & Decoding Process Specification 1.0.0 Errata 1 §5.8.1
//! (`metadata_obu()`), §5.8.2 (`metadata_itut_t35()`), §5.8.3
//! (`metadata_hdr_cll()`), §5.8.4 (`metadata_hdr_mdcv()`) and §6.7.2-§6.7.4,
//! transcribed in `private/specs-verified/aomedia/av1/av1-02-descriptors-and-obu-syntax.md`
//! and `av1-04-obu-and-sequence-semantics.md`; HDR10+ placement:
//! `private/specs/aom_av1_hdr10plus_v1.0.1.html` §2.1.

use super::{MetadataType, Result, read_leb128};
use broadcast_core::wire::Reader;

/// Number of colour primaries of `metadata_hdr_mdcv()` (§5.8.4: red, green, blue).
pub const MDCV_PRIMARY_COUNT: usize = 3;
/// `itu_t_t35_country_code` that announces an extension byte (§5.8.2).
pub const T35_COUNTRY_CODE_EXTENSION_ESCAPE: u8 = 0xFF;
/// The `trailing_bits()` byte a metadata OBU ends with when its payload is
/// byte aligned (§5.3.4).
const TRAILING_BITS_BYTE: u8 = 0x80;

/// `metadata_hdr_cll()` (§5.8.3, §6.7.3): MaxCLL and MaxFALL in cd/m2.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContentLightLevel {
    max_cll: u16,
    max_fall: u16,
}

impl ContentLightLevel {
    /// `max_cll`: the maximum content light level (CEA-861.3 Appendix A).
    pub const fn max_cll(&self) -> u16 {
        self.max_cll
    }

    /// `max_fall`: the maximum frame-average light level.
    pub const fn max_fall(&self) -> u16 {
        self.max_fall
    }
}

/// `metadata_hdr_mdcv()` (§5.8.4, §6.7.4), every field as the wire fixed-point
/// value: chromaticities 0.16, `luminance_max` 24.8, `luminance_min` 18.14, in
/// cd/m2.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MasteringDisplay {
    primaries: [(u16, u16); MDCV_PRIMARY_COUNT],
    white_point: (u16, u16),
    luminance_max: u32,
    luminance_min: u32,
}

impl MasteringDisplay {
    /// `(primary_chromaticity_x[i], primary_chromaticity_y[i])` for red,
    /// green and blue, 0.16 fixed point.
    pub const fn primaries(&self) -> [(u16, u16); MDCV_PRIMARY_COUNT] {
        self.primaries
    }

    /// `(white_point_chromaticity_x, white_point_chromaticity_y)`, 0.16 fixed
    /// point.
    pub const fn white_point(&self) -> (u16, u16) {
        self.white_point
    }

    /// `luminance_max`, 24.8 fixed point cd/m2.
    pub const fn luminance_max(&self) -> u32 {
        self.luminance_max
    }

    /// `luminance_min`, 18.14 fixed point cd/m2.
    pub const fn luminance_min(&self) -> u32 {
        self.luminance_min
    }
}

/// `metadata_itut_t35()` (§5.8.2): the country code and the registered
/// payload, whose syntax an outside specification defines.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ItuT35<'a> {
    country_code: u8,
    country_code_extension: Option<u8>,
    payload: &'a [u8],
}

impl<'a> ItuT35<'a> {
    /// `itu_t_t35_country_code`.
    pub const fn country_code(&self) -> u8 {
        self.country_code
    }

    /// `itu_t_t35_country_code_extension_byte`, present when the country code
    /// is `0xFF`.
    pub const fn country_code_extension(&self) -> Option<u8> {
        self.country_code_extension
    }

    /// `itu_t_t35_payload_bytes`, from the terminal provider code, without
    /// the zero padding and the `trailing_bits()` byte (the last non-zero byte
    /// is the end of the valid content, §5.8.2).
    pub const fn payload(&self) -> &'a [u8] {
        self.payload
    }
}

/// The typed body of an `OBU_METADATA` payload.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MetadataObu<'a> {
    /// `METADATA_TYPE_HDR_CLL`.
    HdrCll(ContentLightLevel),
    /// `METADATA_TYPE_HDR_MDCV`.
    HdrMdcv(MasteringDisplay),
    /// `METADATA_TYPE_ITUT_T35`.
    ItuT35(ItuT35<'a>),
    /// Any other `metadata_type`: scalability, timecode, reserved and user
    /// private bodies are not read here.
    Other(MetadataType),
}

/// Read the `metadata_obu()` of one OBU payload (the bytes after the OBU
/// header, extension and size field).
///
/// # Errors
/// A typed error naming the field when the payload ends inside the
/// `metadata_type` or inside the fixed body of a recognised type.
pub fn parse_metadata_obu(payload: &[u8]) -> Result<MetadataObu<'_>> {
    let (code, _, body_at) = read_leb128(payload, 0)?;
    let kind = MetadataType::from_wire(u64::from(code));
    let mut r = Reader::new(payload.get(body_at..).unwrap_or_default());
    Ok(match kind {
        MetadataType::HdrCll => MetadataObu::HdrCll(ContentLightLevel {
            max_cll: r.u16("max_cll")?,
            max_fall: r.u16("max_fall")?,
        }),
        MetadataType::HdrMdcv => {
            let mut primaries = [(0u16, 0u16); MDCV_PRIMARY_COUNT];
            for primary in &mut primaries {
                *primary = (
                    r.u16("primary_chromaticity_x")?,
                    r.u16("primary_chromaticity_y")?,
                );
            }
            MetadataObu::HdrMdcv(MasteringDisplay {
                primaries,
                white_point: (
                    r.u16("white_point_chromaticity_x")?,
                    r.u16("white_point_chromaticity_y")?,
                ),
                luminance_max: r.u32("luminance_max")?,
                luminance_min: r.u32("luminance_min")?,
            })
        }
        MetadataType::ItutT35 => {
            let country_code = r.u8("itu_t_t35_country_code")?;
            let country_code_extension = if country_code == T35_COUNTRY_CODE_EXTENSION_ESCAPE {
                Some(r.u8("itu_t_t35_country_code_extension_byte")?)
            } else {
                None
            };
            MetadataObu::ItuT35(ItuT35 {
                country_code,
                country_code_extension,
                payload: valid_content(r.rest()),
            })
        }
        other => MetadataObu::Other(other),
    })
}

fn valid_content(bytes: &[u8]) -> &[u8] {
    let end = bytes.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
    let content = &bytes[..end];
    match content.split_last() {
        Some((&TRAILING_BITS_BYTE, rest)) => rest,
        _ => content,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    fn obu_payload(kind: u8, body: &[u8]) -> Vec<u8> {
        let mut v = alloc::vec![kind];
        v.extend_from_slice(body);
        v.push(TRAILING_BITS_BYTE);
        v
    }

    #[test]
    fn content_light_level_is_read() {
        let p = obu_payload(1, &[0x03, 0xE8, 0x01, 0x90]);
        let MetadataObu::HdrCll(c) = parse_metadata_obu(&p).unwrap() else {
            panic!("not HDR_CLL");
        };
        assert_eq!((c.max_cll(), c.max_fall()), (1000, 400));
    }

    #[test]
    fn mastering_display_keeps_the_wire_fixed_point() {
        let mut body = Vec::new();
        for v in [
            0x8000u16, 0x4000, 0x2000, 0x1000, 0x0800, 0x0400, 0x5000, 0x5800,
        ] {
            body.extend_from_slice(&v.to_be_bytes());
        }
        body.extend_from_slice(&0x0003_E800u32.to_be_bytes());
        body.extend_from_slice(&0x0000_0200u32.to_be_bytes());
        let p = obu_payload(2, &body);
        let MetadataObu::HdrMdcv(m) = parse_metadata_obu(&p).unwrap() else {
            panic!("not HDR_MDCV");
        };
        assert_eq!(
            m.primaries(),
            [(0x8000, 0x4000), (0x2000, 0x1000), (0x0800, 0x0400)]
        );
        assert_eq!(m.white_point(), (0x5000, 0x5800));
        assert_eq!(m.luminance_max(), 0x0003_E800);
        assert_eq!(m.luminance_min(), 0x0200);
    }

    #[test]
    fn t35_payload_loses_padding_and_the_trailing_bits_byte() {
        let mut p = obu_payload(4, &[0xB5, 0x00, 0x3C, 0x00, 0x01, 0x04, 0x01, 0x77]);
        p.extend_from_slice(&[0, 0]);
        let MetadataObu::ItuT35(t) = parse_metadata_obu(&p).unwrap() else {
            panic!("not T.35");
        };
        assert_eq!(t.country_code(), 0xB5);
        assert_eq!(t.country_code_extension(), None);
        assert_eq!(t.payload(), &[0x00, 0x3C, 0x00, 0x01, 0x04, 0x01, 0x77]);

        let p = obu_payload(4, &[0xFF, 0x12, 0x99]);
        let MetadataObu::ItuT35(t) = parse_metadata_obu(&p).unwrap() else {
            panic!("not T.35");
        };
        assert_eq!(t.country_code_extension(), Some(0x12));
        assert_eq!(t.payload(), &[0x99]);
    }

    #[test]
    fn other_types_and_short_bodies() {
        assert_eq!(
            parse_metadata_obu(&obu_payload(5, &[1, 2, 3])).unwrap(),
            MetadataObu::Other(MetadataType::Timecode)
        );
        assert!(parse_metadata_obu(&[]).is_err());
        assert!(parse_metadata_obu(&[1, 0x03]).is_err());
        assert!(parse_metadata_obu(&[2, 0, 0, 0, 0]).is_err());
        assert!(parse_metadata_obu(&[4]).is_err());
    }
}
