//! HDR10 static metadata: the H.265 mastering display colour volume and
//! content light level SEI messages, and the alternative transfer
//! characteristics message that signals HLG over another VUI transfer.
//!
//! - H.264 carries the same two messages with the same syntax (D.1.29, D.1.31,
//!   payloadType 137 and 144), read by [`HdrStaticMetadata::absorb_avc_sei_nal`].
//! - AV1: `metadata_hdr_cll()` and `metadata_hdr_mdcv()` (§5.8.3, §5.8.4) are
//!   converted to the H.265 units by [`HdrStaticMetadata::absorb_av1_metadata_obu`].
//! - Alternative transfer characteristics: ITU-T H.264 D.1.32 / D.2.32 and
//!   H.265 D.2.38 / D.3.38 (payloadType 147), `preferred_transfer_characteristics`
//!   `u(8)`; ETSI TS 101 154 V2.10.1 §5.14.4.4.2.1 (HEVC HLG10 streams carry it with
//!   value 18).
//!
//! - SEI syntax: ITU-T H.265 D.2.28 (payloadType 137) and D.2.35 (payloadType
//!   144), semantics D.3.28 / D.3.35; transcribed in
//!   `private/specs-verified/mpeg/hdr/h265-d2-28-mastering-display-syntax.md`,
//!   `h265-d2-35-content-light-level-syntax.md` and
//!   `h265-sei-payload-dispatch.md`.
//! - Box layout: the `mdcv` / `clli` body types live in [`isobmff::hdr_boxes`];
//!   the SEI payload and the box body are byte-identical, so one type serves
//!   both and the box header is added by the sample-entry writer.

use crate::error::Result;
use crate::facts::TransferCharacteristics;
use crate::findings::{Findings, ParseFinding};
use crate::nal::{
    AVC_NAL_HEADER_LEN, AVC_NAL_SEI, HEVC_NAL_HEADER_LEN, HEVC_PREFIX_SEI_NUT, NalCodec,
    hevc_prefix_sei_nal, nal_unit_type, sei_messages,
};
use alloc::vec::Vec;
use broadcast_core::{Parse, Serialize};
#[cfg(feature = "av1")]
use isobmff::hdr_boxes::ChromaticityXy;
use isobmff::hdr_boxes::{
    BOX_TYPE_LEN, CLLI_FOURCC, ContentLightLevel, MDCV_FOURCC, MasteringDisplayColourVolume,
};
use isobmff::hevc_config::HEVCDecoderConfigurationRecord;

/// SEI `payloadType` of `mastering_display_colour_volume` (H.265 D.2.28).
pub const SEI_PAYLOAD_MASTERING_DISPLAY_COLOUR_VOLUME: u32 = 137;
/// SEI `payloadType` of `content_light_level_info` (H.265 D.2.35).
pub const SEI_PAYLOAD_CONTENT_LIGHT_LEVEL_INFO: u32 = 144;

/// SEI `payloadType` of `alternative_transfer_characteristics` (H.264 D.1.32,
/// H.265 D.2.38).
pub const SEI_PAYLOAD_ALTERNATIVE_TRANSFER_CHARACTERISTICS: u32 = 147;

/// `mdcv` chromaticity increments across the full 0..1 range: 50000 (H.265 D.3.28).
#[cfg(feature = "av1")]
const CHROMATICITY_RESOLUTION: u32 = 50_000;
/// Divisor of the half-unit added before an integer division to round it.
#[cfg(feature = "av1")]
const ROUNDING_DIVISOR: u64 = 2;
/// AV1 0.16 fixed point: the value of 1.0 (§6.7.4).
#[cfg(feature = "av1")]
const AV1_CHROMATICITY_FULL_SCALE: u32 = 1 << 16;
/// `mdcv` luminance increments in one cd/m2: 10000 (H.265 D.3.28).
#[cfg(feature = "av1")]
const LUMINANCE_UNITS_PER_CD_M2: u64 = 10_000;
/// Fractional bits of AV1 `luminance_max`, 24.8 fixed point (§6.7.4).
#[cfg(feature = "av1")]
const AV1_LUMINANCE_MAX_FRACTION_BITS: u32 = 8;
/// Fractional bits of AV1 `luminance_min`, 18.14 fixed point (§6.7.4).
#[cfg(feature = "av1")]
const AV1_LUMINANCE_MIN_FRACTION_BITS: u32 = 14;

/// The static HDR10 metadata a video track carries: whichever of the two SEI
/// messages were seen (the first occurrence of each is kept), and the
/// `preferred_transfer_characteristics` of an alternative transfer
/// characteristics message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct HdrStaticMetadata {
    mastering_display: Option<MasteringDisplayColourVolume>,
    content_light_level: Option<ContentLightLevel>,
    preferred_transfer: Option<TransferCharacteristics>,
}

impl HdrStaticMetadata {
    /// The metadata these messages state.
    #[must_use]
    pub fn new(
        mastering_display: Option<MasteringDisplayColourVolume>,
        content_light_level: Option<ContentLightLevel>,
    ) -> Self {
        Self {
            mastering_display,
            content_light_level,
            preferred_transfer: None,
        }
    }

    /// The same metadata with the `preferred_transfer_characteristics` of an
    /// alternative transfer characteristics SEI message.
    #[must_use]
    pub fn with_preferred_transfer(mut self, preferred: TransferCharacteristics) -> Self {
        self.preferred_transfer = Some(preferred);
        self
    }

    /// `preferred_transfer_characteristics`, when an alternative transfer
    /// characteristics SEI message (147) was seen.
    #[must_use]
    pub fn preferred_transfer(&self) -> Option<TransferCharacteristics> {
        self.preferred_transfer
    }

    /// The `transferCharacteristics` of H.264 D.2.32 / H.265 D.3.38: the
    /// preferred value when the SEI message is present, otherwise the value
    /// `vui` of the parameter set's colour description (`None` when neither
    /// is signalled).
    #[must_use]
    pub fn effective_transfer(
        &self,
        vui: Option<TransferCharacteristics>,
    ) -> Option<TransferCharacteristics> {
        self.preferred_transfer.or(vui)
    }

    /// `mastering_display_colour_volume`, when signalled.
    #[must_use]
    pub fn mastering_display(&self) -> Option<&MasteringDisplayColourVolume> {
        self.mastering_display.as_ref()
    }

    /// `content_light_level_info`, when signalled.
    #[must_use]
    pub fn content_light_level(&self) -> Option<&ContentLightLevel> {
        self.content_light_level.as_ref()
    }

    /// No metadata present.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.mastering_display.is_none()
            && self.content_light_level.is_none()
            && self.preferred_transfer.is_none()
    }

    /// Fold the messages of one HEVC prefix SEI NAL unit (2-byte NAL header
    /// included) into `self`, keeping any value already present. A message
    /// whose payload does not parse is recorded in `findings`.
    pub fn absorb_hevc_sei_nal(&mut self, nal: &[u8], findings: &mut Findings) {
        if nal.len() <= HEVC_NAL_HEADER_LEN
            || nal_unit_type(NalCodec::Hevc, nal) != Some(HEVC_PREFIX_SEI_NUT)
        {
            return;
        }
        self.absorb_messages(&nal[HEVC_NAL_HEADER_LEN..], HEVC_NAL_HEADER_LEN, findings);
    }

    /// Fold the messages of one H.264 SEI NAL unit (1-byte NAL header
    /// included) into `self`, keeping any value already present. A message
    /// whose payload does not parse is recorded in `findings`.
    pub fn absorb_avc_sei_nal(&mut self, nal: &[u8], findings: &mut Findings) {
        if nal.len() <= AVC_NAL_HEADER_LEN || nal_unit_type(NalCodec::Avc, nal) != Some(AVC_NAL_SEI)
        {
            return;
        }
        self.absorb_messages(&nal[AVC_NAL_HEADER_LEN..], AVC_NAL_HEADER_LEN, findings);
    }

    /// Fold one AV1 `OBU_METADATA` payload (the bytes after the OBU header and
    /// size field) into `self`, keeping any value already present. The AV1
    /// fixed-point values are converted to the units of the H.265 messages and
    /// the `mdcv` / `clli` boxes: a chromaticity `v / 65536` to increments of
    /// 0.00002, `luminance_max` (24.8) and `luminance_min` (18.14) to
    /// increments of 0.0001 cd/m2, each rounded half up. A value that does not
    /// fit its `mdcv` field, and a payload that does not parse, are recorded
    /// in `findings` and leave `self` as it was.
    #[cfg(feature = "av1")]
    pub fn absorb_av1_metadata_obu(&mut self, payload: &[u8], findings: &mut Findings) {
        use crate::av1::{MetadataObu, parse_metadata_obu};
        match parse_metadata_obu(payload) {
            Ok(MetadataObu::HdrCll(c)) if self.content_light_level.is_none() => {
                self.content_light_level = Some(ContentLightLevel {
                    max_content_light_level: c.max_cll(),
                    max_pic_average_light_level: c.max_fall(),
                });
            }
            Ok(MetadataObu::HdrMdcv(m)) if self.mastering_display.is_none() => {
                match mastering_display_from_av1(&m) {
                    Some(value) => self.mastering_display = Some(value),
                    None => findings.push(ParseFinding::hdr_metadata(0)),
                }
            }
            Err(_) => findings.push(ParseFinding::hdr_metadata(0)),
            Ok(_) => {}
        }
    }

    /// Fold the metadata OBUs of a low-overhead AV1 bitstream into `self` —
    /// an AV1 sample or the `configOBUs` of an `av1C` record. Each
    /// `OBU_METADATA` goes through [`absorb_av1_metadata_obu`](Self::absorb_av1_metadata_obu);
    /// a malformed OBU ends the walk and is recorded in `findings`.
    #[cfg(feature = "av1")]
    pub fn absorb_av1_obus(&mut self, bytes: &[u8], findings: &mut Findings) {
        for payload in crate::av1::metadata_obus(bytes, findings) {
            self.absorb_av1_metadata_obu(payload, findings);
        }
    }

    fn absorb_messages(&mut self, body: &[u8], offset: usize, findings: &mut Findings) {
        for (payload_type, payload) in sei_messages(body, findings) {
            match payload_type {
                SEI_PAYLOAD_MASTERING_DISPLAY_COLOUR_VOLUME if self.mastering_display.is_none() => {
                    match MasteringDisplayColourVolume::parse(&payload) {
                        Ok(value) => self.mastering_display = Some(value),
                        Err(_) => findings.push(ParseFinding::hdr_metadata(offset)),
                    }
                }
                SEI_PAYLOAD_CONTENT_LIGHT_LEVEL_INFO if self.content_light_level.is_none() => {
                    match ContentLightLevel::parse(&payload) {
                        Ok(value) => self.content_light_level = Some(value),
                        Err(_) => findings.push(ParseFinding::hdr_metadata(offset)),
                    }
                }
                SEI_PAYLOAD_ALTERNATIVE_TRANSFER_CHARACTERISTICS
                    if self.preferred_transfer.is_none() =>
                {
                    match payload.as_slice() {
                        [preferred] => {
                            self.preferred_transfer =
                                Some(TransferCharacteristics::from_wire(*preferred));
                        }
                        _ => findings.push(ParseFinding::hdr_metadata(offset)),
                    }
                }
                _ => {}
            }
        }
    }

    /// A prefix SEI NAL unit holding only the declarative `mdcv` / `clli`
    /// messages (ISO/IEC 14496-15:2017 §8.3.3.1.1 restricts the `hvcC` SEI array to
    /// declarative messages); `None` when empty.
    pub fn to_hevc_declarative_sei_nal(&self) -> Result<Option<Vec<u8>>> {
        let mut payloads: Vec<(u32, Vec<u8>)> = Vec::new();
        if let Some(m) = &self.mastering_display {
            payloads.push((
                SEI_PAYLOAD_MASTERING_DISPLAY_COLOUR_VOLUME,
                m.try_to_bytes()?,
            ));
        }
        if let Some(c) = &self.content_light_level {
            payloads.push((SEI_PAYLOAD_CONTENT_LIGHT_LEVEL_INFO, c.try_to_bytes()?));
        }
        if let Some(preferred) = &self.preferred_transfer {
            payloads.push((
                SEI_PAYLOAD_ALTERNATIVE_TRANSFER_CHARACTERISTICS,
                alloc::vec![preferred.code()],
            ));
        }
        if payloads.is_empty() {
            return Ok(None);
        }
        let messages: Vec<(u32, &[u8])> =
            payloads.iter().map(|(t, p)| (*t, p.as_slice())).collect();
        Ok(Some(hevc_prefix_sei_nal(&messages)))
    }

    /// Whether a prefix SEI NAL unit carries either HDR static message.
    #[cfg(test)]
    pub(crate) fn hevc_sei_nal_carries_hdr(nal: &[u8]) -> bool {
        let mut m = Self::default();
        m.absorb_hevc_sei_nal(nal, &mut Findings::new());
        !m.is_empty()
    }

    /// Metadata found in the prefix SEI NAL units of an `hvcC` record; `None`
    /// when there are none. A message whose payload does not parse is recorded
    /// in `findings`.
    pub fn from_hevc_record(
        record: &HEVCDecoderConfigurationRecord,
        findings: &mut Findings,
    ) -> Option<Self> {
        let mut m = Self::default();
        for array in &record.arrays {
            if array.nal_unit_type != HEVC_PREFIX_SEI_NUT {
                continue;
            }
            for nal in &array.nalus {
                m.absorb_hevc_sei_nal(nal.get(), findings);
            }
        }
        (!m.is_empty()).then_some(m)
    }

    /// The `mdcv` / `clli` sample-entry child boxes as `(fourcc, body)`, in
    /// the order `mdcv` then `clli`.
    pub fn sample_entry_boxes(&self) -> Result<Vec<([u8; BOX_TYPE_LEN], Vec<u8>)>> {
        let mut out = Vec::new();
        if let Some(m) = &self.mastering_display {
            out.push((MDCV_FOURCC, m.try_to_bytes()?));
        }
        if let Some(c) = &self.content_light_level {
            out.push((CLLI_FOURCC, c.try_to_bytes()?));
        }
        Ok(out)
    }

    /// Read `mdcv` / `clli` bodies found among sample-entry child boxes
    /// (`(fourcc, body)`); the first of each wins. `None` when neither parses.
    pub fn from_sample_entry_boxes<'a>(
        boxes: impl IntoIterator<Item = (&'a [u8; BOX_TYPE_LEN], &'a [u8])>,
    ) -> Option<Self> {
        let mut m = Self::default();
        for (fourcc, body) in boxes {
            if *fourcc == MDCV_FOURCC && m.mastering_display.is_none() {
                m.mastering_display = MasteringDisplayColourVolume::parse(body).ok();
            } else if *fourcc == CLLI_FOURCC && m.content_light_level.is_none() {
                m.content_light_level = ContentLightLevel::parse(body).ok();
            }
        }
        (!m.is_empty()).then_some(m)
    }
}

/// AV1 0.16 chromaticity to the 0.00002 increments of H.265 D.3.28.
#[cfg(feature = "av1")]
fn chromaticity_from_av1((x, y): (u16, u16)) -> Option<ChromaticityXy> {
    let convert = |v: u16| {
        let scaled = (u64::from(v) * u64::from(CHROMATICITY_RESOLUTION)
            + u64::from(AV1_CHROMATICITY_FULL_SCALE) / ROUNDING_DIVISOR)
            / u64::from(AV1_CHROMATICITY_FULL_SCALE);
        u16::try_from(scaled).ok()
    };
    Some(ChromaticityXy {
        x: convert(x)?,
        y: convert(y)?,
    })
}

/// AV1 fixed point luminance with `fraction_bits` fractional bits to the
/// 0.0001 cd/m2 increments of H.265 D.3.28.
#[cfg(feature = "av1")]
fn luminance_from_av1(value: u32, fraction_bits: u32) -> Option<u32> {
    let one = 1u64 << fraction_bits;
    let scaled = (u64::from(value) * LUMINANCE_UNITS_PER_CD_M2 + one / ROUNDING_DIVISOR) / one;
    u32::try_from(scaled).ok()
}

#[cfg(feature = "av1")]
fn mastering_display_from_av1(
    m: &crate::av1::MasteringDisplay,
) -> Option<MasteringDisplayColourVolume> {
    // AV1 `primary_chromaticity_*[i]` is red, green, blue (§6.7.4); the
    // `mdcv` body (H.265 D.2.28) is green, blue, red.
    let [red, green, blue] = m.primaries();
    Some(MasteringDisplayColourVolume {
        display_primaries: [
            chromaticity_from_av1(green)?,
            chromaticity_from_av1(blue)?,
            chromaticity_from_av1(red)?,
        ],
        white_point: chromaticity_from_av1(m.white_point())?,
        max_display_mastering_luminance: luminance_from_av1(
            m.luminance_max(),
            AV1_LUMINANCE_MAX_FRACTION_BITS,
        )?,
        min_display_mastering_luminance: luminance_from_av1(
            m.luminance_min(),
            AV1_LUMINANCE_MIN_FRACTION_BITS,
        )?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use isobmff::hdr_boxes::{CLLI_PAYLOAD_LEN, ChromaticityXy, MDCV_PAYLOAD_LEN};

    const MDCV_BODY: [u8; 24] = [
        0x33, 0xc2, 0x86, 0xc4, 0x1d, 0x4c, 0x0b, 0xb8, 0x84, 0xd0, 0x3e, 0x80, 0x3d, 0x13, 0x40,
        0x42, 0x00, 0x98, 0x96, 0x80, 0x00, 0x00, 0x00, 0x01,
    ];
    const CLLI_BODY: [u8; 4] = [0x03, 0xe8, 0x01, 0x90];

    #[test]
    fn mdcv_round_trips_and_decodes() {
        let m = MasteringDisplayColourVolume::parse(&MDCV_BODY).unwrap();
        assert_eq!(
            m.display_primaries[0],
            ChromaticityXy { x: 13250, y: 34500 }
        );
        assert_eq!(m.white_point, ChromaticityXy { x: 15635, y: 16450 });
        assert_eq!(m.max_display_mastering_luminance, 10_000_000);
        assert_eq!(m.min_display_mastering_luminance, 1);
        assert_eq!(m.try_to_bytes().unwrap(), MDCV_BODY);
        let mut m2 = m;
        m2.white_point.x += 1;
        assert_ne!(m2.try_to_bytes().unwrap(), MDCV_BODY);
    }

    #[test]
    fn clli_round_trips_and_decodes() {
        let c = ContentLightLevel::parse(&CLLI_BODY).unwrap();
        assert_eq!(c.max_content_light_level, 1000);
        assert_eq!(c.max_pic_average_light_level, 400);
        assert_eq!(c.try_to_bytes().unwrap(), CLLI_BODY);
    }

    #[test]
    fn wrong_lengths_are_rejected() {
        assert!(matches!(
            MasteringDisplayColourVolume::parse(&MDCV_BODY[..23]),
            Err(isobmff::Error::BufferTooShort(..))
        ));
        let mut long = MDCV_BODY.to_vec();
        long.push(0);
        assert!(matches!(
            MasteringDisplayColourVolume::parse(&long),
            Err(isobmff::Error::InvalidValue(..))
        ));
        assert!(matches!(
            ContentLightLevel::parse(&CLLI_BODY[..3]),
            Err(isobmff::Error::BufferTooShort(..))
        ));
    }

    #[test]
    fn serializing_into_a_short_buffer_is_an_error() {
        let m = MasteringDisplayColourVolume::parse(&MDCV_BODY).unwrap();
        let mut short = [0u8; MDCV_PAYLOAD_LEN - 1];
        assert!(matches!(
            m.serialize_into(&mut short),
            Err(isobmff::Error::OutputBufferTooSmall(..))
        ));
        let c = ContentLightLevel::parse(&CLLI_BODY).unwrap();
        let mut short = [0u8; CLLI_PAYLOAD_LEN - 1];
        assert!(matches!(
            c.serialize_into(&mut short),
            Err(isobmff::Error::OutputBufferTooSmall(..))
        ));
    }

    #[test]
    fn sei_nal_with_both_messages_is_absorbed() {
        let mut nal = alloc::vec![HEVC_PREFIX_SEI_NUT << 1, 1];
        nal.push(137);
        nal.push(24);
        nal.extend_from_slice(&MDCV_BODY);
        nal.push(144);
        nal.push(4);
        nal.extend_from_slice(&CLLI_BODY);
        nal.push(0x80);
        let mut m = HdrStaticMetadata::default();
        m.absorb_hevc_sei_nal(&nal, &mut Findings::new());
        assert_eq!(
            m.mastering_display.unwrap().try_to_bytes().unwrap(),
            MDCV_BODY
        );
        assert_eq!(
            m.content_light_level.unwrap().try_to_bytes().unwrap(),
            CLLI_BODY
        );
        assert!(HdrStaticMetadata::hevc_sei_nal_carries_hdr(&nal));
    }

    #[test]
    fn unrelated_sei_is_ignored() {
        let nal = [HEVC_PREFIX_SEI_NUT << 1, 1, 5, 1, 0xAA, 0x80];
        assert!(!HdrStaticMetadata::hevc_sei_nal_carries_hdr(&nal));
    }

    #[test]
    fn declarative_sei_nal_drops_other_messages() {
        let mdcv = [0x11u8; MDCV_PAYLOAD_LEN];
        let clli = [0x03, 0xE8, 0x01, 0x90];
        let other = [0xA5u8; 6];
        let bundled = hevc_prefix_sei_nal(&[
            (SEI_PAYLOAD_MASTERING_DISPLAY_COLOUR_VOLUME, &mdcv),
            (4, &other),
            (SEI_PAYLOAD_CONTENT_LIGHT_LEVEL_INFO, &clli),
        ]);
        let mut m = HdrStaticMetadata::default();
        m.absorb_hevc_sei_nal(&bundled, &mut Findings::new());
        assert!(m.mastering_display.is_some() && m.content_light_level.is_some());
        let rebuilt = m.to_hevc_declarative_sei_nal().unwrap().unwrap();
        let types: Vec<u32> = sei_messages(&rebuilt[HEVC_NAL_HEADER_LEN..], &mut Findings::new())
            .into_iter()
            .map(|(t, _)| t)
            .collect();
        assert_eq!(
            types,
            [
                SEI_PAYLOAD_MASTERING_DISPLAY_COLOUR_VOLUME,
                SEI_PAYLOAD_CONTENT_LIGHT_LEVEL_INFO
            ]
        );
        assert!(
            HdrStaticMetadata::default()
                .to_hevc_declarative_sei_nal()
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn alternative_transfer_characteristics_is_read_from_hevc_and_avc() {
        let hevc =
            hevc_prefix_sei_nal(&[(SEI_PAYLOAD_ALTERNATIVE_TRANSFER_CHARACTERISTICS, &[18])]);
        let mut m = HdrStaticMetadata::default();
        m.absorb_hevc_sei_nal(&hevc, &mut Findings::new());
        assert_eq!(
            m.preferred_transfer(),
            Some(TransferCharacteristics::AribStdB67)
        );
        assert!(!m.is_empty());

        let avc = [AVC_NAL_SEI, 147, 1, 18, 0x80];
        let mut a = HdrStaticMetadata::default();
        a.absorb_avc_sei_nal(&avc, &mut Findings::new());
        assert_eq!(
            a.preferred_transfer(),
            Some(TransferCharacteristics::AribStdB67)
        );
    }

    #[test]
    fn avc_sei_carries_the_hdr10_static_messages() {
        let mut nal = alloc::vec![AVC_NAL_SEI, 137, 24];
        nal.extend_from_slice(&MDCV_BODY);
        nal.extend_from_slice(&[144, 4]);
        nal.extend_from_slice(&CLLI_BODY);
        nal.push(0x80);
        let mut m = HdrStaticMetadata::default();
        m.absorb_avc_sei_nal(&nal, &mut Findings::new());
        assert_eq!(
            m.mastering_display().unwrap().try_to_bytes().unwrap(),
            MDCV_BODY
        );
        assert_eq!(
            m.content_light_level().unwrap().try_to_bytes().unwrap(),
            CLLI_BODY
        );
    }

    #[test]
    fn a_damaged_avc_message_costs_only_itself() {
        let mut nal = alloc::vec![AVC_NAL_SEI, 137, 23];
        nal.extend_from_slice(&MDCV_BODY[..23]);
        nal.extend_from_slice(&[144, 4]);
        nal.extend_from_slice(&CLLI_BODY);
        nal.push(0x80);
        let mut findings = Findings::new();
        let mut m = HdrStaticMetadata::default();
        m.absorb_avc_sei_nal(&nal, &mut findings);
        assert!(m.mastering_display().is_none());
        assert!(m.content_light_level().is_some());
        assert!(!findings.is_empty());
    }

    #[cfg(feature = "av1")]
    fn av1_metadata_obu(kind: u8, body: &[u8]) -> Vec<u8> {
        let mut v = alloc::vec![kind];
        v.extend_from_slice(body);
        v.push(0x80);
        v
    }

    /// The `mdcv` body of the real HDR10 stream above, written as AV1
    /// fixed point, comes back as the same `mdcv` values.
    #[cfg(feature = "av1")]
    #[test]
    fn av1_mastering_display_converts_to_the_mdcv_units() {
        let reference = MasteringDisplayColourVolume::parse(&MDCV_BODY).unwrap();
        let to_av1 = |c: u16| ((u32::from(c) * 65_536 + 25_000) / 50_000) as u16;
        let mut body = Vec::new();
        // AV1 order is red, green, blue (§6.7.4); `display_primaries` is
        // green, blue, red (H.265 D.2.28).
        let [green, blue, red] = reference.display_primaries;
        for p in [red, green, blue] {
            body.extend_from_slice(&to_av1(p.x).to_be_bytes());
            body.extend_from_slice(&to_av1(p.y).to_be_bytes());
        }
        body.extend_from_slice(&to_av1(reference.white_point.x).to_be_bytes());
        body.extend_from_slice(&to_av1(reference.white_point.y).to_be_bytes());
        body.extend_from_slice(&(1000u32 << 8).to_be_bytes());
        body.extend_from_slice(&2u32.to_be_bytes());
        let mut m = HdrStaticMetadata::default();
        m.absorb_av1_metadata_obu(&av1_metadata_obu(2, &body), &mut Findings::new());
        assert_eq!(m.mastering_display(), Some(&reference));

        let mut c = HdrStaticMetadata::default();
        c.absorb_av1_metadata_obu(
            &av1_metadata_obu(1, &[0x03, 0xE8, 0x01, 0x90]),
            &mut Findings::new(),
        );
        assert_eq!(
            c.content_light_level().unwrap().try_to_bytes().unwrap(),
            CLLI_BODY
        );
    }

    #[cfg(feature = "av1")]
    #[test]
    fn av1_values_that_do_not_fit_are_reported_not_clamped() {
        let mut body = Vec::new();
        for _ in 0..8 {
            body.extend_from_slice(&0u16.to_be_bytes());
        }
        body.extend_from_slice(&u32::MAX.to_be_bytes());
        body.extend_from_slice(&0u32.to_be_bytes());
        let mut findings = Findings::new();
        let mut m = HdrStaticMetadata::default();
        m.absorb_av1_metadata_obu(&av1_metadata_obu(2, &body), &mut findings);
        assert!(m.mastering_display().is_none());
        assert!(!findings.is_empty());

        let mut findings = Findings::new();
        m.absorb_av1_metadata_obu(&av1_metadata_obu(2, &[0; 5]), &mut findings);
        assert!(!findings.is_empty());
    }

    #[test]
    fn effective_transfer_prefers_the_sei_over_the_vui() {
        let hlg = HdrStaticMetadata::default()
            .with_preferred_transfer(TransferCharacteristics::AribStdB67);
        let vui = Some(TransferCharacteristics::Bt2020_10Bit);
        assert_eq!(
            hlg.effective_transfer(vui),
            Some(TransferCharacteristics::AribStdB67)
        );
        assert_eq!(HdrStaticMetadata::default().effective_transfer(vui), vui);
        assert_eq!(HdrStaticMetadata::default().effective_transfer(None), None);
    }

    #[test]
    fn a_damaged_alternative_transfer_message_costs_only_itself() {
        let nal = hevc_prefix_sei_nal(&[
            (SEI_PAYLOAD_ALTERNATIVE_TRANSFER_CHARACTERISTICS, &[18, 18]),
            (SEI_PAYLOAD_CONTENT_LIGHT_LEVEL_INFO, &CLLI_BODY),
        ]);
        let mut findings = Findings::new();
        let mut m = HdrStaticMetadata::default();
        m.absorb_hevc_sei_nal(&nal, &mut findings);
        assert_eq!(m.preferred_transfer(), None);
        assert!(m.content_light_level().is_some());
        assert!(!findings.is_empty());
    }

    #[test]
    fn declarative_sei_nal_keeps_the_preferred_transfer() {
        let m = HdrStaticMetadata::default()
            .with_preferred_transfer(TransferCharacteristics::AribStdB67);
        let nal = m.to_hevc_declarative_sei_nal().unwrap().unwrap();
        let mut back = HdrStaticMetadata::default();
        back.absorb_hevc_sei_nal(&nal, &mut Findings::new());
        assert_eq!(back, m);
    }

    #[test]
    fn one_message_is_not_empty() {
        let mdcv_only = HdrStaticMetadata::new(
            Some(MasteringDisplayColourVolume::parse(&MDCV_BODY).unwrap()),
            None,
        );
        assert!(!mdcv_only.is_empty(), "only mastering_display present");
        let clli_only =
            HdrStaticMetadata::new(None, Some(ContentLightLevel::parse(&CLLI_BODY).unwrap()));
        assert!(!clli_only.is_empty(), "only content_light_level present");
        assert!(HdrStaticMetadata::default().is_empty());
    }

    #[test]
    fn a_single_sample_entry_box_is_read() {
        let m = HdrStaticMetadata::from_sample_entry_boxes([(&MDCV_FOURCC, &MDCV_BODY[..])])
            .expect("a single mdcv box");
        assert_eq!(
            m.mastering_display.unwrap().try_to_bytes().unwrap(),
            MDCV_BODY
        );
        assert!(m.content_light_level.is_none());
        let c = HdrStaticMetadata::from_sample_entry_boxes([(&CLLI_FOURCC, &CLLI_BODY[..])])
            .expect("a single clli box");
        assert!(c.mastering_display.is_none());
        assert_eq!(
            c.content_light_level.unwrap().try_to_bytes().unwrap(),
            CLLI_BODY
        );
    }

    #[test]
    fn a_suffix_or_short_sei_nal_is_ignored() {
        // H.265 Table 7-1: `SUFFIX_SEI_NUT`.
        const HEVC_SUFFIX_SEI_NUT: u8 = 40;
        let mdcv = [0x11u8; MDCV_PAYLOAD_LEN];
        let mut suffix =
            hevc_prefix_sei_nal(&[(SEI_PAYLOAD_MASTERING_DISPLAY_COLOUR_VOLUME, &mdcv)]);
        suffix[0] = HEVC_SUFFIX_SEI_NUT << 1;
        let mut m = HdrStaticMetadata::default();
        m.absorb_hevc_sei_nal(&suffix, &mut Findings::new());
        assert!(m.is_empty(), "a suffix SEI NAL carries no prefix message");

        let mut m = HdrStaticMetadata::default();
        m.absorb_hevc_sei_nal(&[HEVC_PREFIX_SEI_NUT << 1, 1], &mut Findings::new());
        assert!(m.is_empty(), "a bare 2-byte NAL has no SEI body");
    }

    #[test]
    fn the_first_message_of_each_kind_is_kept() {
        const MDCV_OTHER: [u8; 24] = [0x22; 24];
        const CLLI_OTHER: [u8; 4] = [0x00, 0x64, 0x00, 0x32];
        let first = hevc_prefix_sei_nal(&[
            (SEI_PAYLOAD_MASTERING_DISPLAY_COLOUR_VOLUME, &MDCV_BODY),
            (SEI_PAYLOAD_CONTENT_LIGHT_LEVEL_INFO, &CLLI_BODY),
        ]);
        let second = hevc_prefix_sei_nal(&[
            (SEI_PAYLOAD_MASTERING_DISPLAY_COLOUR_VOLUME, &MDCV_OTHER),
            (SEI_PAYLOAD_CONTENT_LIGHT_LEVEL_INFO, &CLLI_OTHER),
        ]);
        let mut m = HdrStaticMetadata::default();
        m.absorb_hevc_sei_nal(&first, &mut Findings::new());
        m.absorb_hevc_sei_nal(&second, &mut Findings::new());
        assert_eq!(
            m.mastering_display.unwrap().try_to_bytes().unwrap(),
            MDCV_BODY,
            "the first mdcv message wins"
        );
        assert_eq!(
            m.content_light_level.unwrap().try_to_bytes().unwrap(),
            CLLI_BODY,
            "the first clli message wins"
        );

        let from_boxes = HdrStaticMetadata::from_sample_entry_boxes([
            (&MDCV_FOURCC, &MDCV_BODY[..]),
            (&MDCV_FOURCC, &MDCV_OTHER[..]),
            (&CLLI_FOURCC, &CLLI_BODY[..]),
            (&CLLI_FOURCC, &CLLI_OTHER[..]),
        ])
        .expect("four boxes");
        assert_eq!(
            from_boxes
                .mastering_display
                .unwrap()
                .try_to_bytes()
                .unwrap(),
            MDCV_BODY,
            "the first mdcv box wins"
        );
        assert_eq!(
            from_boxes
                .content_light_level
                .unwrap()
                .try_to_bytes()
                .unwrap(),
            CLLI_BODY,
            "the first clli box wins"
        );
    }
}
