use super::*;
use crate::sample_groups::group_entries_more::*;
use crate::sample_groups::group_entries_nalu::*;
use broadcast_core::wire::Writer;

// SampleGroupDescriptionBox — sgpd (ISO/IEC 14496-12:2026 §8.9.3)
// ---------------------------------------------------------------------------

/// A parsed entry in the sgpd sample group description table.
///
/// `'roll'` (§10.1 RollRecoveryEntry) and the grouping types this crate
/// models (clauses 10.2 to 10.13 and the image-sequence and region entries of
/// ISO/IEC 23008-12:2025) are typed field by field; any other grouping type,
/// and a body that is not the clause's layout, carries its bytes in
/// [`SgpdEntry::Unknown`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum SgpdEntry {
    /// RollRecoveryEntry for grouping type `'roll'` (§10.1).
    ///
    /// `roll_distance` is the number of samples that must be decoded before the
    /// stream is usable (negative = pre-roll, positive = post-roll).
    Roll {
        /// Roll distance in samples. Negative = pre-roll.
        roll_distance: i16,
    },
    /// AudioPreRollEntry for grouping type `'prol'` (§10.1): samples that are
    /// independently decodable, whose decoder output is correct only after
    /// decoding the stated number of samples.
    Prol {
        /// Roll distance in samples, positive for the pre-roll count.
        roll_distance: i16,
    },
    /// VisualEquivalenceEntry for grouping type `'eqiv'` (23008-12 6.8.1.2).
    Eqiv {
        /// `time_offset`, in the timescale `timescale_multiplier` states.
        time_offset: i16,
        /// `timescale_multiplier`, an 8.8 fixed-point value.
        timescale_multiplier: u16,
    },
    /// AutoExposureBracketingEntry for `'aebr'` (6.8.6.2.2).
    Aebr {
        /// `exposure_step`.
        exposure_step: i8,
        /// `exposure_numerator`.
        exposure_numerator: i8,
    },
    /// WhiteBalanceBracketingEntry for `'wbbr'` (6.8.6.3.2).
    Wbbr {
        /// `blue_amber`, in Kelvin.
        blue_amber: u16,
        /// `green_magenta`, in 1/100 Duv.
        green_magenta: i8,
    },
    /// FocusBracketingEntry for `'fobr'` (6.8.6.4.2).
    Fobr {
        /// `focus_distance_numerator`.
        focus_distance_numerator: u16,
        /// `focus_distance_denominator`.
        focus_distance_denominator: u16,
    },
    /// FlashExposureBracketingEntry for `'afbr'` (6.8.6.5.2).
    Afbr {
        /// `flash_exposure_numerator`.
        flash_exposure_numerator: i8,
        /// `flash_exposure_denominator`.
        flash_exposure_denominator: i8,
    },
    /// DepthOfFieldBracketingEntry for `'dobr'` (6.8.6.6.2).
    Dobr {
        /// `f_stop_numerator`.
        f_stop_numerator: i8,
        /// `f_stop_denominator`.
        f_stop_denominator: i8,
    },
    /// PanoramaEntry for `'pano'` (6.8.8.2).
    Pano {
        /// `frame_number`.
        frame_number: u16,
    },
    /// DirectReferenceSamplesList for `'refs'` (7.4.1).
    Refs(crate::image_sequence::DirectReferenceSamplesList),
    /// Region-to-annotation mapping for `'regm'` (11.4.3.1).
    Regm(crate::region::RegionAnnotationMap),
    /// UserDescriptionSampleGroupEntry for `'udes'` (11.4.3.2).
    Udes(crate::region::UserDescriptionSampleGroupEntry),
    /// TileRegionGroupEntry for `'trif'` (ISO/IEC 14496-15:2017 10.3.2).
    Trif(crate::nalu_config_ext::TileRegionGroupEntry),
    /// OperatingPointsInformation for `'oinf'` (ISO/IEC 14496-15:2017 9.6.2).
    Oinf(crate::operating_points::OperatingPointsRecord),
    /// VisualRandomAccessEntry for `'rap '` (§10.4).
    Rap(VisualRandomAccessEntry),
    /// TemporalLevelEntry for `'tele'` (§10.5).
    Tele(TemporalLevelEntry),
    /// SAPEntry for `'sap '` (§10.6).
    Sap(SAPEntry),
    /// VisualEdrapEntry for `'edrp'` (§10.11).
    Edrp(VisualEdrapEntry),
    /// AlternativeStartupEntry for `'alst'` (§10.3).
    Alst(AlternativeStartupEntry),
    /// T35SampleGroupEntry for `'it35'` (§10.13).
    It35(T35SampleGroupEntry),
    /// EssentialDescriptionsHierarchyEntry for `'esgh'` (§10.12).
    Esgh(EssentialDescriptionsHierarchyEntry),
    /// RateShareEntry for `'rash'` (§10.2).
    Rash(RateShareEntry),
    /// CleanApertureEntry for `'casg'` (§10.10.2).
    Casg(CleanApertureEntry),
    /// VisualDRAPEntry for `'drap'` (§10.8.2).
    Drap(VisualDrapEntry),
    /// PixelAspectRatioEntry for `'pasr'` (§10.9.2).
    Pasr(PixelAspectRatioEntry),
    /// SampleToMetadataItemEntry for `'stmi'` (§10.7.2).
    Stmi(SampleToMetadataItemEntry),
    /// AvcSubSequenceEntry for `'avss'` (ISO/IEC 14496-15:2017 5.4.7.2).
    Avss(AvcSubSequenceEntry),
    /// AvcLayerEntry for `'avll'` (ISO/IEC 14496-15:2017 5.4.7.3).
    Avll(AvcLayerEntry),
    /// SyncSampleEntry for `'sync'` (ISO/IEC 14496-15:2017 8.4.4).
    Sync(SyncSampleEntry),
    /// TemporalLayerEntry for `'tscl'` (ISO/IEC 14496-15:2017 8.4.5).
    Tscl(TemporalLayerEntry),
    /// TemporalSubLayerEntry for `'tsas'` (ISO/IEC 14496-15:2017 8.4.6).
    Tsas(TemporalSubLayerEntry),
    /// StepwiseTemporalLayerEntry for `'stsa'` (ISO/IEC 14496-15:2017 8.4.7).
    Stsa(StepwiseTemporalLayerEntry),
    /// LhvcExternalBaseLayerInfo for `'lbli'` (ISO/IEC 14496-15:2017 9.6.1).
    Lbli(LhvcExternalBaseLayerInfo),
    /// LayerInfoGroupEntry for `'linf'` (ISO/IEC 14496-15:2017 9.6.3).
    Linf(LayerInfoGroupEntry),
    /// NaluMapEntry for `'nalm'` (ISO/IEC 14496-15:2017 10.2).
    Nalm(NaluMapEntry),
    /// ScalableGroupEntry for `'scif'` (ISO/IEC 14496-15:2017 Annex B.2.11.2).
    Scif(ScalableGroupEntry),
    /// MultiviewGroupEntry for `'mvif'` (ISO/IEC 14496-15:2017 Annex B.2.11.3).
    Mvif(MultiviewGroupEntry),
    /// ScalableNaluMapEntry for `'scnm'` (ISO/IEC 14496-15:2017 Annex B.3.2).
    Scnm(ScalableNaluMapEntry),
    /// DecodeRetimingEntry for `'dtrt'` (ISO/IEC 14496-15:2017 Annex B.4.2).
    Dtrt(DecodeRetimingEntry),
    /// ViewPriorityEntry for `'vipr'` (ISO/IEC 14496-15:2017 Annex B.5.2).
    Vipr(ViewPriorityEntry),
    /// Av1ForwardKeyFrameSampleGroupEntry for `'av1f'` (AV1 ISOBMFF binding 2.5).
    Av1f(Av1ForwardKeyFrameSampleGroupEntry),
    /// Av1MultiFrameSampleGroupEntry for `'av1m'` (AV1 ISOBMFF binding 2.6).
    Av1m(Av1MultiFrameSampleGroupEntry),
    /// Av1SwitchFrameSampleGroupEntry for `'av1s'` (AV1 ISOBMFF binding 2.7).
    Av1s(Av1SwitchFrameSampleGroupEntry),
    /// Av1MetadataSampleGroupEntry for `'av1M'` (AV1 ISOBMFF binding 2.8).
    Av1Meta(Av1MetadataSampleGroupEntry),
    /// PssAnnexGSampleGroupEntry for `'3gag'` (ETSI TS 126 244 9.2.1).
    Gag3g(PssAnnexGSampleGroupEntry),
    /// VideoHrdSampleGroupEntry for `'avcb'` (ETSI TS 126 244 9.2.2).
    Avcb(VideoHrdSampleGroupEntry),
    /// Raw bytes for any grouping type not specifically handled.
    Unknown(Vec<u8>),
}

/// A `roll` sample-group description: `roll_distance` (`signed int(16)`),
/// ISO/IEC 14496-12:2026 §10.1.2.
pub(super) const ROLL_ENTRY_LEN: usize = 2;
/// An `prol` sample-group description: the same signed 16-bit distance.
pub(super) const PROL_ENTRY_LEN: usize = 2;

impl SgpdEntry {
    /// The samples a decoder must decode before its output is correct, when
    /// this entry states a pre-roll (§10.1.3): a negative `roll` distance or a
    /// positive `prol` distance. A positive `roll` distance is post-roll
    /// (gradual refresh), not a pre-roll requirement, and yields `None`.
    #[must_use]
    pub fn pre_roll_samples(&self) -> Option<u32> {
        match self {
            Self::Roll { roll_distance } if *roll_distance < 0 => {
                u32::try_from(-i32::from(*roll_distance)).ok()
            }
            Self::Prol { roll_distance } if *roll_distance > 0 => {
                u32::try_from(*roll_distance).ok()
            }
            _ => None,
        }
    }

    /// Serialized size of this entry on the wire (body bytes only, no length prefix).
    pub fn wire_len(&self) -> usize {
        match self {
            Self::Roll { .. } => ROLL_ENTRY_LEN,
            Self::Prol { .. } => PROL_ENTRY_LEN,
            Self::Eqiv { .. } => EQIV_ENTRY_LEN,
            Self::Aebr { .. } => AEBR_ENTRY_LEN,
            Self::Wbbr { .. } => WBBR_ENTRY_LEN,
            Self::Fobr { .. } => FOBR_ENTRY_LEN,
            Self::Afbr { .. } => AFBR_ENTRY_LEN,
            Self::Dobr { .. } => DOBR_ENTRY_LEN,
            Self::Pano { .. } => PANO_ENTRY_LEN,
            Self::Refs(value) => value.serialized_len(),
            Self::Regm(value) => value.body_len(),
            Self::Udes(value) => value.body_len(),
            Self::Trif(value) => value.body_len(),
            Self::Oinf(value) => value.serialized_len(),
            Self::Rap(value) => value.body_len(),
            Self::Tele(value) => value.body_len(),
            Self::Sap(value) => value.body_len(),
            Self::Edrp(value) => value.body_len(),
            Self::Alst(value) => value.body_len(),
            Self::It35(value) => value.body_len(),
            Self::Esgh(value) => value.body_len(),
            Self::Rash(value) => value.body_len(),
            Self::Casg(value) => value.encoded_len(),
            Self::Drap(value) => value.encoded_len(),
            Self::Pasr(value) => value.encoded_len(),
            Self::Stmi(value) => value.encoded_len(),
            Self::Avss(value) => value.encoded_len(),
            Self::Avll(value) => value.encoded_len(),
            Self::Sync(value) => value.encoded_len(),
            Self::Tscl(value) => value.encoded_len(),
            Self::Tsas(_) => 0,
            Self::Stsa(_) => 0,
            Self::Lbli(value) => value.encoded_len(),
            Self::Linf(value) => value.encoded_len(),
            Self::Nalm(value) => value.encoded_len(),
            Self::Scif(value) => value.body_len().unwrap_or(0),
            Self::Mvif(value) => value.body_len().unwrap_or(0),
            Self::Scnm(value) => value.encoded_len(),
            Self::Dtrt(value) => value.encoded_len(),
            Self::Vipr(value) => value.encoded_len(),
            Self::Av1f(value) => value.encoded_len(),
            Self::Av1m(_) => 0,
            Self::Av1s(_) => 0,
            Self::Av1Meta(_) => 0,
            Self::Gag3g(value) => value.encoded_len(),
            Self::Avcb(value) => value.encoded_len(),
            Self::Unknown(v) => v.len(),
        }
    }

    /// Write this entry's body (no length prefix) into `buf`, returning the
    /// bytes written.
    pub fn encode(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.wire_len();
        need_out(buf, need, "SgpdEntry")?;
        let mut writer = Writer::new(buf);
        match self {
            Self::Roll { roll_distance } | Self::Prol { roll_distance } => {
                writer.i16(*roll_distance, "roll_distance")?;
            }
            Self::Eqiv {
                time_offset,
                timescale_multiplier,
            } => {
                writer.i16(*time_offset, "time_offset")?;
                writer.u16(*timescale_multiplier, "timescale_multiplier")?;
            }
            Self::Aebr {
                exposure_step,
                exposure_numerator,
            }
            | Self::Afbr {
                flash_exposure_numerator: exposure_step,
                flash_exposure_denominator: exposure_numerator,
            }
            | Self::Dobr {
                f_stop_numerator: exposure_step,
                f_stop_denominator: exposure_numerator,
            } => {
                writer.u8(*exposure_step as u8, "numerator")?;
                writer.u8(*exposure_numerator as u8, "denominator")?;
            }
            Self::Wbbr {
                blue_amber,
                green_magenta,
            } => {
                writer.u16(*blue_amber, "blue_amber")?;
                writer.u8(*green_magenta as u8, "green_magenta")?;
            }
            Self::Fobr {
                focus_distance_numerator,
                focus_distance_denominator,
            } => {
                writer.u16(*focus_distance_numerator, "focus_distance_numerator")?;
                writer.u16(*focus_distance_denominator, "focus_distance_denominator")?;
            }
            Self::Pano { frame_number } => writer.u16(*frame_number, "frame_number")?,
            Self::Refs(value) => {
                let mut bytes = alloc::vec![0u8; need];
                let written = value.serialize_into(&mut bytes)?;
                writer.bytes(&bytes[..written], "sgpd entry")?;
            }
            Self::Trif(value) => {
                let mut bytes = alloc::vec![0u8; need];
                let written = value.serialize_into(&mut bytes)?;
                writer.bytes(&bytes[..written], "sgpd entry")?;
            }
            Self::Oinf(value) => {
                let mut bytes = alloc::vec![0u8; need];
                let written = value.serialize_into(&mut bytes)?;
                writer.bytes(&bytes[..written], "sgpd entry")?;
            }
            Self::Regm(value) => {
                let bytes = value.to_bytes()?;
                writer.bytes(&bytes, "sgpd entry")?;
            }
            Self::Udes(value) => {
                let bytes = value.to_bytes()?;
                writer.bytes(&bytes, "sgpd entry")?;
            }
            Self::Rap(value) => put_entry(&mut writer, value, need)?,
            Self::Tele(value) => put_entry(&mut writer, value, need)?,
            Self::Sap(value) => put_entry(&mut writer, value, need)?,
            Self::Edrp(value) => put_entry(&mut writer, value, need)?,
            Self::Alst(value) => put_entry(&mut writer, value, need)?,
            Self::It35(value) => put_entry(&mut writer, value, need)?,
            Self::Esgh(value) => put_entry(&mut writer, value, need)?,
            Self::Rash(value) => put_entry(&mut writer, value, need)?,
            Self::Casg(value) => put_entry(&mut writer, value, need)?,
            Self::Drap(value) => put_entry(&mut writer, value, need)?,
            Self::Pasr(value) => put_entry(&mut writer, value, need)?,
            Self::Stmi(value) => put_entry(&mut writer, value, need)?,
            Self::Avss(value) => put_entry(&mut writer, value, need)?,
            Self::Avll(value) => put_entry(&mut writer, value, need)?,
            Self::Sync(value) => put_entry(&mut writer, value, need)?,
            Self::Tscl(value) => put_entry(&mut writer, value, need)?,
            Self::Tsas(_) | Self::Stsa(_) | Self::Av1m(_) | Self::Av1s(_) | Self::Av1Meta(_) => {}
            Self::Lbli(value) => put_entry(&mut writer, value, need)?,
            Self::Linf(value) => put_entry(&mut writer, value, need)?,
            Self::Nalm(value) => put_entry(&mut writer, value, need)?,
            Self::Scif(value) => put_entry(&mut writer, value, need)?,
            Self::Mvif(value) => put_entry(&mut writer, value, need)?,
            Self::Scnm(value) => put_entry(&mut writer, value, need)?,
            Self::Dtrt(value) => put_entry(&mut writer, value, need)?,
            Self::Vipr(value) => put_entry(&mut writer, value, need)?,
            Self::Av1f(value) => put_entry(&mut writer, value, need)?,
            Self::Gag3g(value) => put_entry(&mut writer, value, need)?,
            Self::Avcb(value) => put_entry(&mut writer, value, need)?,
            Self::Unknown(v) => writer.bytes(v, "sgpd entry")?,
        }
        Ok(writer.position())
    }
}

/// Write one body-only entry into the sgpd entry stream.
fn put_entry<E: Serialize<Error = Error>>(
    writer: &mut Writer<'_>,
    value: &E,
    need: usize,
) -> Result<()> {
    let mut bytes = alloc::vec![0u8; need];
    let written = value.serialize_into(&mut bytes)?;
    writer.bytes(&bytes[..written], "sgpd entry")?;
    Ok(())
}

/// The typed form of one sample group entry body, when this module models the
/// grouping type and the body is exactly the length (or, for a variable-length
/// entry, the layout) it states.
#[cfg(test)]
mod typed_entry_tests {
    use super::*;

    #[test]
    fn u16_at_reads_big_endian_or_reports_a_short_body() {
        assert_eq!(u16_at(&[0x12, 0x34], 0), Some(0x1234));
        assert_eq!(u16_at(&[0, 0x12, 0x34], 1), Some(0x1234));
        assert_eq!(u16_at(&[0x12], 0), None);
    }

    #[test]
    fn typed_entry_reads_fixed_layouts_at_their_declared_widths() {
        assert_eq!(
            typed_entry(GROUPING_TYPE_ROLL, &[0xFF, 0xFE]),
            Some(SgpdEntry::Roll { roll_distance: -2 })
        );
        assert_eq!(
            typed_entry(GROUPING_TYPE_EQIV, &[0xFF, 0xFF, 0x01, 0x00]),
            Some(SgpdEntry::Eqiv {
                time_offset: -1,
                timescale_multiplier: 256,
            })
        );
        assert_eq!(
            typed_entry(GROUPING_TYPE_AEBR, &[0x01, 0x02]),
            Some(SgpdEntry::Aebr {
                exposure_step: 1,
                exposure_numerator: 2,
            })
        );
        assert_eq!(typed_entry(GROUPING_TYPE_ROLL, &[0]), None);
    }
}

/// Read a big-endian `u16` at `offset`, or `None` when the body is too short.
pub(super) fn u16_at(bytes: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_be_bytes(
        *bytes.get(offset..offset + U16_LEN)?.first_chunk()?,
    ))
}

pub(super) fn typed_entry(grouping_type: u32, bytes: &[u8]) -> Option<SgpdEntry> {
    match grouping_type {
        GROUPING_TYPE_ROLL if bytes.len() == ROLL_ENTRY_LEN => Some(SgpdEntry::Roll {
            roll_distance: i16::from_be_bytes(*bytes.first_chunk()?),
        }),
        GROUPING_TYPE_PROL if bytes.len() == PROL_ENTRY_LEN => Some(SgpdEntry::Prol {
            roll_distance: i16::from_be_bytes(*bytes.first_chunk()?),
        }),
        GROUPING_TYPE_EQIV if bytes.len() == EQIV_ENTRY_LEN => Some(SgpdEntry::Eqiv {
            time_offset: i16::from_be_bytes(*bytes.first_chunk()?),
            timescale_multiplier: u16_at(bytes, SECOND_U16_OFFSET)?,
        }),
        GROUPING_TYPE_AEBR if bytes.len() == AEBR_ENTRY_LEN => Some(SgpdEntry::Aebr {
            exposure_step: bytes[0] as i8,
            exposure_numerator: bytes[1] as i8,
        }),
        GROUPING_TYPE_WBBR if bytes.len() == WBBR_ENTRY_LEN => Some(SgpdEntry::Wbbr {
            blue_amber: u16_at(bytes, 0)?,
            green_magenta: bytes[SECOND_U16_OFFSET] as i8,
        }),
        GROUPING_TYPE_FOBR if bytes.len() == FOBR_ENTRY_LEN => Some(SgpdEntry::Fobr {
            focus_distance_numerator: u16_at(bytes, 0)?,
            focus_distance_denominator: u16_at(bytes, SECOND_U16_OFFSET)?,
        }),
        GROUPING_TYPE_AFBR if bytes.len() == AFBR_ENTRY_LEN => Some(SgpdEntry::Afbr {
            flash_exposure_numerator: bytes[0] as i8,
            flash_exposure_denominator: bytes[1] as i8,
        }),
        GROUPING_TYPE_DOBR if bytes.len() == DOBR_ENTRY_LEN => Some(SgpdEntry::Dobr {
            f_stop_numerator: bytes[0] as i8,
            f_stop_denominator: bytes[1] as i8,
        }),
        GROUPING_TYPE_PANO if bytes.len() == PANO_ENTRY_LEN => Some(SgpdEntry::Pano {
            frame_number: u16_at(bytes, 0)?,
        }),
        GROUPING_TYPE_REFS => crate::image_sequence::DirectReferenceSamplesList::parse(bytes)
            .ok()
            .map(SgpdEntry::Refs),
        GROUPING_TYPE_REGM => crate::region::RegionAnnotationMap::parse(bytes)
            .ok()
            .map(SgpdEntry::Regm),
        GROUPING_TYPE_UDES => crate::region::UserDescriptionSampleGroupEntry::parse(bytes)
            .ok()
            .map(SgpdEntry::Udes),
        GROUPING_TYPE_OINF => crate::operating_points::OperatingPointsRecord::parse(bytes)
            .ok()
            .map(SgpdEntry::Oinf),
        GROUPING_TYPE_TRIF => crate::nalu_config_ext::TileRegionGroupEntry::parse(bytes)
            .ok()
            .map(SgpdEntry::Trif),
        GROUPING_TYPE_RAP => VisualRandomAccessEntry::parse(bytes)
            .ok()
            .map(SgpdEntry::Rap),
        GROUPING_TYPE_TELE => TemporalLevelEntry::parse(bytes).ok().map(SgpdEntry::Tele),
        GROUPING_TYPE_SAP => SAPEntry::parse(bytes).ok().map(SgpdEntry::Sap),
        GROUPING_TYPE_EDRP => VisualEdrapEntry::parse(bytes).ok().map(SgpdEntry::Edrp),
        GROUPING_TYPE_ALST => AlternativeStartupEntry::parse(bytes)
            .ok()
            .map(SgpdEntry::Alst),
        GROUPING_TYPE_IT35 => T35SampleGroupEntry::parse(bytes).ok().map(SgpdEntry::It35),
        GROUPING_TYPE_ESGH => EssentialDescriptionsHierarchyEntry::parse(bytes)
            .ok()
            .map(SgpdEntry::Esgh),
        GROUPING_TYPE_RASH => RateShareEntry::parse(bytes).ok().map(SgpdEntry::Rash),
        GROUPING_TYPE_CASG => CleanApertureEntry::parse(bytes).ok().map(SgpdEntry::Casg),
        GROUPING_TYPE_DRAP => VisualDrapEntry::parse(bytes).ok().map(SgpdEntry::Drap),
        GROUPING_TYPE_PASR => PixelAspectRatioEntry::parse(bytes)
            .ok()
            .map(SgpdEntry::Pasr),
        GROUPING_TYPE_STMI => SampleToMetadataItemEntry::parse(bytes)
            .ok()
            .map(SgpdEntry::Stmi),
        GROUPING_TYPE_AVSS => AvcSubSequenceEntry::parse(bytes).ok().map(SgpdEntry::Avss),
        GROUPING_TYPE_AVLL => AvcLayerEntry::parse(bytes).ok().map(SgpdEntry::Avll),
        GROUPING_TYPE_SYNC => SyncSampleEntry::parse(bytes).ok().map(SgpdEntry::Sync),
        GROUPING_TYPE_TSCL => TemporalLayerEntry::parse(bytes).ok().map(SgpdEntry::Tscl),
        GROUPING_TYPE_TSAS => TemporalSubLayerEntry::parse(bytes)
            .ok()
            .map(SgpdEntry::Tsas),
        GROUPING_TYPE_STSA => StepwiseTemporalLayerEntry::parse(bytes)
            .ok()
            .map(SgpdEntry::Stsa),
        GROUPING_TYPE_LBLI => LhvcExternalBaseLayerInfo::parse(bytes)
            .ok()
            .map(SgpdEntry::Lbli),
        GROUPING_TYPE_LINF => LayerInfoGroupEntry::parse(bytes).ok().map(SgpdEntry::Linf),
        GROUPING_TYPE_NALM => NaluMapEntry::parse(bytes).ok().map(SgpdEntry::Nalm),
        GROUPING_TYPE_SCIF => ScalableGroupEntry::parse(bytes).ok().map(SgpdEntry::Scif),
        GROUPING_TYPE_MVIF => MultiviewGroupEntry::parse(bytes).ok().map(SgpdEntry::Mvif),
        GROUPING_TYPE_SCNM => ScalableNaluMapEntry::parse(bytes).ok().map(SgpdEntry::Scnm),
        GROUPING_TYPE_DTRT => DecodeRetimingEntry::parse(bytes).ok().map(SgpdEntry::Dtrt),
        GROUPING_TYPE_VIPR => ViewPriorityEntry::parse(bytes).ok().map(SgpdEntry::Vipr),
        GROUPING_TYPE_AV1F => Av1ForwardKeyFrameSampleGroupEntry::parse(bytes)
            .ok()
            .map(SgpdEntry::Av1f),
        GROUPING_TYPE_AV1M => Av1MultiFrameSampleGroupEntry::parse(bytes)
            .ok()
            .map(SgpdEntry::Av1m),
        GROUPING_TYPE_AV1S => Av1SwitchFrameSampleGroupEntry::parse(bytes)
            .ok()
            .map(SgpdEntry::Av1s),
        GROUPING_TYPE_AV1_META => Av1MetadataSampleGroupEntry::parse(bytes)
            .ok()
            .map(SgpdEntry::Av1Meta),
        GROUPING_TYPE_3GAG => PssAnnexGSampleGroupEntry::parse(bytes)
            .ok()
            .map(SgpdEntry::Gag3g),
        GROUPING_TYPE_AVCB => VideoHrdSampleGroupEntry::parse(bytes)
            .ok()
            .map(SgpdEntry::Avcb),
        _ => None,
    }
}

/// Sample Group Description Box (`sgpd`) — ISO/IEC 14496-12:2026 §8.9.3.2.
///
/// Versions 0 to 3 parse and serialize at their own version.
///
/// Wire layout (FullBox header omitted):
///
/// ```text
/// grouping_type          u(32)
/// default_length         u(32)  — version >= 1
/// default_group_description_index u(32) — version >= 2
/// entry_count            u(32)
/// for each entry:
///   [description_length  u(32)] — only if version >= 1 && default_length == 0
///   SampleGroupEntry (grouping_type)
/// ```
///
/// When `version >= 1` and `default_length != 0`, every entry has the same
/// length (`default_length` bytes). When `default_length == 0`, each entry is
/// preceded by a 4-byte `description_length`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SampleGroupDescriptionBox {
    /// FullBox version.
    pub version: u8,
    /// FullBox flags `[23:0]`.
    pub flags: u32,
    /// Four-CC grouping type (e.g. `GROUPING_TYPE_ROLL`).
    pub grouping_type: u32,
    /// `default_length` (version >= 1). Zero means every entry carries its own
    /// 4-byte `description_length` prefix; a non-zero value is the shared
    /// length of every entry. Written back as the file stated it.
    pub default_length: u32,
    /// `default_group_description_index` (version >= 2, §8.9.3.2; the 2015
    /// edition called it `default_sample_description_index`): `None` for
    /// version < 2, where it is not coded.
    pub default_group_description_index: Option<u32>,
    /// Parsed entries.
    pub entries: Vec<SgpdEntry>,
}

impl SampleGroupDescriptionBox {
    /// The registered sample-grouping type this box describes.
    #[must_use]
    pub fn group_type(&self) -> crate::registered::SampleGroupType {
        crate::registered::SampleGroupType::from_code(self.grouping_type)
    }

    /// Version 3: an essential sample group description (§8.9.3.1). A reader
    /// that does not recognise `grouping_type` must not process the track.
    pub fn is_essential(&self) -> bool {
        self.version >= SGPD_VERSION_ESSENTIAL
    }

    /// Parse the body of an `sgpd` box (after the 8-byte BoxHeader).
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        need_in(
            body,
            FULLBOX_EXTRA_SIZE + core::mem::size_of::<u32>() + core::mem::size_of::<u32>(),
            "sgpd body",
        )?;
        let version = body[0];
        let flags = Reader::at(body, 0).u32("full box header")? & FULLBOX_FLAGS_MASK;
        let mut reader = Reader::at(body, FULLBOX_EXTRA_SIZE);
        let grouping_type = reader.u32("sample group field")?;
        let mut default_group_description_index = None;

        let default_length = if version >= SGPD_VERSION_DEFAULT_LENGTH {
            need_in(
                body,
                body.len() - reader.remaining() + core::mem::size_of::<u32>(),
                "sgpd default_length",
            )?;
            reader.u32("sample group field")?
        } else {
            0
        };
        if version >= SGPD_VERSION_GROUP_INDEX {
            need_in(
                body,
                body.len() - reader.remaining() + core::mem::size_of::<u32>(),
                "sgpd default_group_description_index",
            )?;
            default_group_description_index = Some(reader.u32("sample group field")?);
        }

        need_in(
            body,
            body.len() - reader.remaining() + core::mem::size_of::<u32>(),
            "sgpd entry_count",
        )?;
        let entry_count = reader.u32("sample group field")? as usize;
        let c = body.len() - reader.remaining();

        // Minimum bytes each entry can possibly consume, for bounding the
        // up-front allocation against a hostile `entry_count` (#988): a v1
        // per-entry `description_length` prefix (4 bytes) when
        // `default_length` is 0, else `default_length` itself; 2 bytes for a
        // v0 'roll' entry; 1 byte as a floor for the "consume the rest as one
        // blob" v0 fallback.
        let sgpd_min_entry_len: usize = if version >= SGPD_VERSION_DEFAULT_LENGTH {
            if default_length == 0 {
                SGPD_ENTRY_PREFIX_LEN
            } else {
                default_length as usize
            }
        } else if grouping_type == GROUPING_TYPE_ROLL || grouping_type == GROUPING_TYPE_PROL {
            ROLL_ENTRY_LEN
        } else {
            1
        };
        // Bound `entry_count` by the bytes actually present: every entry
        // consumes at least `sgpd_min_entry_len`, so a count whose minimum
        // footprint exceeds the body is wire-hostile, not something to
        // iterate over (r05-C10 — `bounded_entry_count` below only capped
        // the initial *capacity*, while the loop still ran `entry_count`
        // times pushing empty entries).
        let entry_min_footprint = entry_count.saturating_mul(sgpd_min_entry_len);
        if entry_min_footprint > body.len() - c {
            return Err(Error::BufferTooShort(BufferTooShort::new(
                c.saturating_add(entry_min_footprint),
                body.len(),
                "sgpd entries",
            )));
        }
        let mut entries = Vec::with_capacity(bounded_entry_count(
            body.len().saturating_sub(c),
            sgpd_min_entry_len,
            entry_count,
        ));
        for _ in 0..entry_count {
            let entry_len: usize = if version >= SGPD_VERSION_DEFAULT_LENGTH && default_length == 0
            {
                need_in(
                    body,
                    body.len() - reader.remaining() + SGPD_ENTRY_PREFIX_LEN,
                    "sgpd description_length",
                )?;
                reader.u32("sample group field")? as usize
            } else if version >= SGPD_VERSION_DEFAULT_LENGTH {
                default_length as usize
            } else {
                // version 0: entry size is implied by the grouping_type; we
                // parse until we hit the known size for 'roll'/'prol' (2 bytes), else
                // we consume remaining bytes as one blob (rare / deprecated).
                if grouping_type == GROUPING_TYPE_ROLL || grouping_type == GROUPING_TYPE_PROL {
                    ROLL_ENTRY_LEN
                } else {
                    // unknown v0: consume all remaining as one entry. A
                    // zero-length blob would not advance `c`, so every later
                    // iteration of a hostile `entry_count` pushed another
                    // empty entry — ~4.3 G `Vec` headers from a 24-byte box
                    // (r05-C10). No legitimate group description is empty,
                    // and the bounds check below reports this same error for
                    // a truncated entry.
                    let rest = body.len() - c;
                    if rest == 0 {
                        return Err(Error::BufferTooShort(BufferTooShort::new(
                            c + 1,
                            body.len(),
                            "sgpd entry body",
                        )));
                    }
                    rest
                }
            };
            need_in(
                body,
                body.len() - reader.remaining() + entry_len,
                "sgpd entry body",
            )?;
            let entry_bytes = reader.bytes(entry_len, "sgpd entry body")?;
            // A `roll` description is exactly the 2-byte `roll_distance`
            // (§10.1.2). A box whose v1 `default_length` or per-entry
            // `description_length` is larger therefore carries something this
            // crate does not model after the distance; keeping only the first
            // 2 bytes would re-serialize it 2 bytes wide and shrink the whole
            // entry list (audit r05-W15), so anything else stays opaque and
            // byte-exact.
            let entry = typed_entry(grouping_type, entry_bytes)
                .unwrap_or_else(|| SgpdEntry::Unknown(entry_bytes.to_vec()));
            entries.push(entry);
        }

        Ok(Self {
            version,
            flags,
            grouping_type,
            default_length,
            default_group_description_index,
            entries,
        })
    }
}

impl<'a> Parse<'a> for SampleGroupDescriptionBox {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = parse_typed_body(
            bytes,
            SGPD_TYPE,
            BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + core::mem::size_of::<u32>(),
            "sgpd box",
            "expected sgpd",
        )?;
        Self::parse_body(body)
    }
}

impl Serialize for SampleGroupDescriptionBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        let entry_overhead = if self.per_entry_length() {
            SGPD_ENTRY_PREFIX_LEN
        } else {
            0
        };
        let entries_size: usize = self
            .entries
            .iter()
            .map(|e| entry_overhead + e.wire_len())
            .sum();
        let dl_field = if self.version >= SGPD_VERSION_DEFAULT_LENGTH {
            core::mem::size_of::<u32>()
        } else {
            0
        };
        let index_field = if self.version >= SGPD_VERSION_GROUP_INDEX {
            core::mem::size_of::<u32>()
        } else {
            0
        };
        crate::box_types::box_len(
            BOX_HEADER_MIN_SIZE
                + FULLBOX_EXTRA_SIZE
                + core::mem::size_of::<u32>()
                + dl_field
                + index_field
                + core::mem::size_of::<u32>()
                + entries_size,
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "SampleGroupDescriptionBox")?;
        let per_entry_prefix = self.per_entry_length();
        self.validate_default_length()?;
        let start = crate::box_types::write_full_box_header(
            buf,
            b"sgpd",
            need,
            self.version,
            self.flags,
            false,
        )?;
        let mut writer = Writer::at(buf, start);
        writer.u32(self.grouping_type, "grouping_type")?;
        if self.version >= SGPD_VERSION_DEFAULT_LENGTH {
            writer.u32(self.default_length, "default_length")?;
        }
        if self.version >= SGPD_VERSION_GROUP_INDEX {
            let index = self.default_group_description_index.ok_or(Error::InvalidInput(
                "sgpd version 2 and later require default_group_description_index (ISO/IEC 14496-12:2026 §8.9.3.2)",
            ))?;
            writer.u32(index, "default_group_description_index")?;
        }
        writer.u32(
            broadcast_core::len::fit_u32(self.entries.len(), "entry_count")?,
            "entry_count",
        )?;
        for entry in &self.entries {
            if per_entry_prefix {
                writer.u32(
                    broadcast_core::len::fit_u32(entry.wire_len(), "description_length")?,
                    "description_length",
                )?;
            }
            let mut bytes = alloc::vec![0u8; entry.wire_len()];
            entry.encode(&mut bytes)?;
            writer.bytes(&bytes, "sgpd entry")?;
        }
        Ok(writer.position())
    }
}

impl SampleGroupDescriptionBox {
    /// Whether every entry carries its own `description_length` prefix:
    /// version 1 and later only, and only when the box states
    /// `default_length == 0` (ISO/IEC 14496-12:2026 §8.9.3.2).
    fn per_entry_length(&self) -> bool {
        self.version >= SGPD_VERSION_DEFAULT_LENGTH && self.default_length == 0
    }

    /// A shared `default_length` is the width of every entry (§8.9.3.2), so a
    /// box whose entries disagree with it cannot be written.
    fn validate_default_length(&self) -> Result<()> {
        if self.version < SGPD_VERSION_DEFAULT_LENGTH
            || self.default_length == 0
            || self
                .entries
                .iter()
                .all(|e| e.wire_len() == self.default_length as usize)
        {
            return Ok(());
        }
        Err(Error::InvalidInput(
            "sgpd default_length must equal every entry's width (ISO/IEC 14496-12:2026 §8.9.3.2)",
        ))
    }
}

// ---------------------------------------------------------------------------
