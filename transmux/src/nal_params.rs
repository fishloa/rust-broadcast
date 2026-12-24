//! SPS-dependent NAL helpers that build on the bitstream layer.
//!
//! These functions decode an SPS to answer a question about it, so they need
//! [`broadcast_bitstream::sps`]. The NAL classification they build on is
//! [`broadcast_bitstream::nal`].

use broadcast_bitstream::annexb::iter_length_prefixed_nals;
use broadcast_bitstream::nal::{AVC_NAL_PPS, AVC_NAL_SPS, NalCodec, nal_unit_type};
#[cfg(feature = "rtp")]
use broadcast_bitstream::nal::{is_keyframe_nal, is_vcl_nal};
use isobmff::hevc_config::HEVCConfigurationBox;
use isobmff::nalu_types::{HEVC_PPS_NUT, HEVC_SPS_NUT, HEVC_VPS_NUT, HevcNalUnit};

use crate::error::{Error, Result};
use crate::pipeline::{CodecConfig, Sample};
use alloc::vec::Vec;

/// Output-rectangle `(width, height)` of an H.264 SPS NAL, clamped to `u16`.
///
/// This is the rule the TS demuxer applies to `TrackSpec` dimensions: the
/// luma size after frame cropping (`decode_avc_sps`), `None` if the SPS does
/// not decode.
pub fn avc_sps_dimensions(sps: &[u8]) -> Option<(u16, u16)> {
    let info = broadcast_bitstream::sps::decode_avc_sps(sps).ok()?;
    Some((
        info.width().min(u32::from(u16::MAX)) as u16,
        info.height().min(u32::from(u16::MAX)) as u16,
    ))
}

/// Dimensions from the first decodable SPS (type 7) in a 4-byte length-prefixed
/// H.264 access unit, per [`avc_sps_dimensions`]. `None` if the buffer is
/// malformed or carries no decodable SPS.
pub fn avc_access_unit_dimensions(au: &[u8]) -> Option<(u16, u16)> {
    iter_length_prefixed_nals(au)
        .ok()?
        .into_iter()
        .filter(|nal| nal_unit_type(NalCodec::Avc, nal) == Some(AVC_NAL_SPS))
        .find_map(avc_sps_dimensions)
}

/// Completes an AVC track's placeholder configuration from an in-band access
/// unit: once `config` carries a real `avcC` it is left alone and `true` is
/// returned; otherwise a complete SPS (type 7) + PPS (type 8) pair in `sample`
/// is turned into the decoder configuration record
/// ([`broadcast_bitstream::avc_config_from_sps_pps`]) and installed, and
/// `true` is returned. `false` means `config` still has no complete pair: the
/// sample is not usable yet, or no parameter sets could be built into a
/// record. Dimensions already on `config` are kept.
///
/// One rule for every RTP-delivered AVC source: RFC 6184 §8.2 carries the
/// parameter sets out of band (`sprop-parameter-sets`) or §5.1 in band as
/// STAP-A ahead of an IDR, and a sender may use either.
pub fn complete_avc_config(config: &mut CodecConfig, sample: &Sample) -> bool {
    complete_avc_config_from(config, sample.data.as_ref())
}

fn complete_avc_config_from(config: &mut CodecConfig, au: &[u8]) -> bool {
    let CodecConfig::Avc { config: avc, .. } = config else {
        return true;
    };
    if !avc.config.sps.is_empty() {
        return true;
    }
    let (sps, pps) = broadcast_bitstream::avc_access_unit_parameter_sets(au);
    if sps.is_empty() || pps.is_empty() {
        return false;
    }
    let Ok(record) = broadcast_bitstream::avc_config_from_sps_pps(
        sps.into_iter().map(Into::into).collect(),
        pps.into_iter().map(Into::into).collect(),
    ) else {
        return false;
    };
    *avc = record;
    true
}

/// Output-rectangle `(width, height)` of an H.265 SPS NAL, clamped to `u16`,
/// by the rule of [`avc_sps_dimensions`].
pub fn hevc_sps_dimensions(sps: &[u8]) -> Option<(u16, u16)> {
    let info = broadcast_bitstream::sps::decode_hevc_sps(sps).ok()?;
    Some((
        u16::try_from(info.width()).unwrap_or(u16::MAX),
        u16::try_from(info.height()).unwrap_or(u16::MAX),
    ))
}

/// Largest `vps_video_parameter_set_id` and `sps_seq_parameter_set_id`
/// (ITU-T H.265 §7.4.3.1, §7.4.3.2.1): 0..=15.
const HEVC_VPS_SPS_ID_MAX: u8 = 15;
/// Largest `pps_pic_parameter_set_id` (ITU-T H.265 §7.4.3.3.1): 0..=63.
const HEVC_PPS_ID_MAX: u8 = 63;

/// The whole NAL units of one parameter-set kind, one per parameter-set id.
#[derive(Clone, Default)]
pub(crate) struct KeyedSets {
    kept: Vec<(u8, Vec<u8>)>,
}

impl KeyedSets {
    fn insert(&mut self, id: u8, nal: Vec<u8>) {
        match self.kept.iter_mut().find(|(kept_id, _)| *kept_id == id) {
            Some(slot) => slot.1 = nal,
            None => self.kept.push((id, nal)),
        }
    }

    fn contains(&self, id: u8) -> bool {
        self.kept.iter().any(|(kept_id, _)| *kept_id == id)
    }

    fn is_empty(&self) -> bool {
        self.kept.is_empty()
    }

    #[cfg(feature = "rtp")]
    fn get(&self, id: u8) -> Option<&[u8]> {
        self.kept
            .iter()
            .find(|(kept_id, _)| *kept_id == id)
            .map(|(_, nal)| nal.as_slice())
    }

    #[cfg(feature = "rtp")]
    fn replace_with(&mut self, newer: &Self) {
        for (id, nal) in &newer.kept {
            self.insert(*id, nal.clone());
        }
    }

    fn first(&self) -> Option<&Vec<u8>> {
        self.kept.first().map(|(_, nal)| nal)
    }

    fn into_nals(self) -> Vec<Vec<u8>> {
        self.kept.into_iter().map(|(_, nal)| nal).collect()
    }
}

/// VPS, SPS and PPS.
#[cfg(feature = "rtp")]
const PARAMETER_SET_KINDS: usize = 3;

#[cfg(feature = "rtp")]
fn codec_of(config: &CodecConfig) -> NalCodec {
    match config {
        CodecConfig::Hevc { .. } => NalCodec::Hevc,
        _ => NalCodec::Avc,
    }
}

/// Whether two parameter-set NAL units are the same but for zero bytes at the
/// end, which are not part of a NAL unit (ITU-T H.264 and H.265 Annex B
/// `trailing_zero_8bits`) and which some senders leave on one copy.
#[cfg(feature = "rtp")]
fn same_set(a: &[u8], b: &[u8]) -> bool {
    let trimmed = |nal: &[u8]| {
        nal.iter()
            .rposition(|&octet| octet != 0)
            .map_or(0, |last| last + 1)
    };
    a[..trimmed(a)] == b[..trimmed(b)]
}

/// The parameter sets a depacketised video track has been given: those a
/// consumer that starts at a sync sample holds, and those in force now.
#[cfg(feature = "rtp")]
#[derive(Default)]
pub(crate) struct TrackParameterSets {
    /// The sets of the track's configuration: the stated ones, or without a
    /// complete stated configuration the ones of the first access unit that
    /// completed it, from which a consumer builds its own.
    configured: ParameterSets,
    configured_is_complete: bool,
    in_force: ParameterSets,
}

#[cfg(feature = "rtp")]
impl TrackParameterSets {
    /// Take the sets of a track configuration.
    pub(crate) fn configure(&mut self, config: &CodecConfig) {
        let mut stated = ParameterSets::default();
        match config {
            CodecConfig::Avc { config, .. } => {
                let record = &config.config;
                let sps = record.sps.iter().map(|nal| nal.get());
                for nal in sps.chain(record.pps.iter().map(|nal| nal.get())) {
                    stated.insert(NalCodec::Avc, nal);
                }
            }
            CodecConfig::Hevc { config, .. } => {
                for nal in config.config.arrays.iter().flat_map(|a| a.nalus.iter()) {
                    stated.insert(NalCodec::Hevc, nal.get());
                }
            }
            _ => {}
        }
        self.configured_is_complete = stated.is_complete(codec_of(config));
        let mut in_force = stated.clone();
        in_force.replace_with(&self.in_force);
        self.in_force = in_force;
        self.configured = stated;
    }

    /// Note the sets of an access unit that goes to the consumer.
    pub(crate) fn delivered(&mut self, config: &CodecConfig, au: &[u8]) {
        let sets = ParameterSets::from_access_unit(codec_of(config), au);
        if sets.kinds().iter().all(|kind| kind.is_empty()) {
            return;
        }
        self.in_force.replace_with(&sets);
        if !self.configured_is_complete {
            let mut joined = self.configured.clone();
            joined.replace_with(&sets);
            if joined.is_complete(codec_of(config)) {
                self.configured = joined;
                self.configured_is_complete = true;
            }
        }
    }

    /// Whether a consumer that holds the track's configuration can start
    /// decoding at `au`: it is an IDR (H.265: IRAP) picture, its slices name picture parameter sets, and
    /// those a sequence (and in H.265 a video) parameter set, that is in
    /// force and is either in `au` or the configuration's own.
    pub(crate) fn can_start_at(&self, config: &CodecConfig, au: &[u8]) -> bool {
        self.resolves(config, au, |in_force, configured| {
            configured.is_some_and(|configured| same_set(in_force, configured))
        })
    }

    /// Whether the IDR (H.265: IRAP) picture `au` brings parameter sets, or else
    /// every one its slices refer to is in force.
    pub(crate) fn are_known_for(&self, config: &CodecConfig, au: &[u8]) -> bool {
        let own = ParameterSets::from_access_unit(codec_of(config), au);
        own.kinds().iter().any(|kind| !kind.is_empty()) || self.resolves(config, au, |_, _| true)
    }

    fn resolves(
        &self,
        config: &CodecConfig,
        au: &[u8],
        usable: impl Fn(&[u8], Option<&[u8]>) -> bool,
    ) -> bool {
        let codec = codec_of(config);
        let nals = iter_length_prefixed_nals(au).unwrap_or_default();
        if !nals.iter().any(|nal| is_keyframe_nal(codec, nal)) {
            return false;
        }
        let own = ParameterSets::from_access_unit(codec, au);
        let [own_vps, own_sps, own_pps] = own.kinds();
        let [vps, sps, pps] = self.in_force.kinds();
        let [configured_vps, configured_sps, configured_pps] = self.configured.kinds();
        let set = |own: &KeyedSets, in_force: &KeyedSets, configured: &KeyedSets, id: u8| {
            own.get(id)
                .or_else(|| {
                    in_force
                        .get(id)
                        .filter(|nal| usable(nal, configured.get(id)))
                })
                .map(<[u8]>::to_vec)
        };
        let resolves = |pps_id: u8| {
            let picture = set(own_pps, pps, configured_pps, pps_id)?;
            let sps_id = match codec {
                NalCodec::Hevc => broadcast_bitstream::hevc_pps_ids(&picture)?.1,
                _ => broadcast_bitstream::avc_pps_ids(&picture)?.1,
            };
            let sequence = set(own_sps, sps, configured_sps, sps_id)?;
            if codec == NalCodec::Hevc {
                // Both NAL units open with the u(4) VPS id (ITU-T H.265
                // §7.3.2.1, §7.3.2.2.1).
                let vps_id = broadcast_bitstream::hevc_vps_id(&sequence)?;
                set(own_vps, vps, configured_vps, vps_id)?;
            }
            Some(())
        };
        let mut picture_parameter_sets = nals
            .into_iter()
            .filter(|nal| is_vcl_nal(codec, nal))
            .filter_map(|nal| match codec {
                // `None` for a segment that is not the picture's first.
                NalCodec::Hevc => broadcast_bitstream::hevc_slice_pps_id(nal).map(Some),
                _ => Some(broadcast_bitstream::avc_slice_pps_id(nal)),
            })
            .peekable();
        picture_parameter_sets.peek().is_some()
            && picture_parameter_sets.all(|id| id.and_then(resolves).is_some())
    }
}

/// Parameter sets by kind, each a whole NAL unit, at most one per parameter-set
/// id (H.265 VPS and SPS 0..=15, PPS 0..=63; H.264 SPS 0..=31, PPS 0..=255, no
/// VPS): a later set replaces an
/// earlier one of its id, and a set whose id does not decode is not kept.
#[derive(Clone, Default)]
pub(crate) struct ParameterSets {
    pub(crate) vps: KeyedSets,
    pub(crate) sps: KeyedSets,
    pub(crate) pps: KeyedSets,
}

impl ParameterSets {
    /// Keeps `nal` when it is a parameter set of `codec` whose id decodes in
    /// range; `false` otherwise.
    pub(crate) fn insert(&mut self, codec: NalCodec, nal: &[u8]) -> bool {
        let Some(kind) = nal_unit_type(codec, nal) else {
            return false;
        };
        if codec == NalCodec::Avc {
            let (list, id) = match kind {
                AVC_NAL_SPS => (&mut self.sps, broadcast_bitstream::avc_sps_id(nal)),
                AVC_NAL_PPS => (
                    &mut self.pps,
                    broadcast_bitstream::avc_pps_ids(nal).map(|(pps_id, _)| pps_id),
                ),
                _ => return false,
            };
            return id.inspect(|&id| list.insert(id, nal.to_vec())).is_some();
        }
        let (list, id, max) = match kind {
            HEVC_VPS_NUT => (
                &mut self.vps,
                broadcast_bitstream::hevc_vps_id(nal),
                HEVC_VPS_SPS_ID_MAX,
            ),
            HEVC_SPS_NUT => (
                &mut self.sps,
                broadcast_bitstream::hevc_sps_id(nal),
                HEVC_VPS_SPS_ID_MAX,
            ),
            HEVC_PPS_NUT => (
                &mut self.pps,
                broadcast_bitstream::hevc_pps_id(nal),
                HEVC_PPS_ID_MAX,
            ),
            _ => return false,
        };
        match id.filter(|&id| id <= max) {
            Some(id) => {
                list.insert(id, nal.to_vec());
                true
            }
            None => false,
        }
    }

    fn from_access_unit(codec: NalCodec, au: &[u8]) -> Self {
        let mut sets = Self::default();
        for nal in iter_length_prefixed_nals(au).unwrap_or_default() {
            sets.insert(codec, nal);
        }
        sets
    }

    #[cfg(feature = "rtp")]
    fn kinds(&self) -> [&KeyedSets; PARAMETER_SET_KINDS] {
        [&self.vps, &self.sps, &self.pps]
    }

    #[cfg(feature = "rtp")]
    fn replace_with(&mut self, newer: &Self) {
        self.vps.replace_with(&newer.vps);
        self.sps.replace_with(&newer.sps);
        self.pps.replace_with(&newer.pps);
    }

    /// Whether there is a set of every kind `codec` decodes with.
    #[cfg(feature = "rtp")]
    fn is_complete(&self, codec: NalCodec) -> bool {
        (codec != NalCodec::Hevc || !self.vps.is_empty())
            && !self.sps.is_empty()
            && !self.pps.is_empty()
    }

    /// Adds the sets `config` states whose id no set already held carries.
    fn fill_missing_from(&mut self, config: &HEVCConfigurationBox) {
        for nal in config
            .config
            .arrays
            .iter()
            .flat_map(|array| array.nalus.iter())
        {
            let mut stated = Self::default();
            if stated.insert(NalCodec::Hevc, nal.get()) {
                self.keep_unseen(stated);
            }
        }
    }

    fn keep_unseen(&mut self, stated: Self) {
        for (held, stated) in [
            (&mut self.vps, stated.vps),
            (&mut self.sps, stated.sps),
            (&mut self.pps, stated.pps),
        ] {
            for (id, nal) in stated.kept {
                if !held.contains(id) {
                    held.insert(id, nal);
                }
            }
        }
    }

    /// The VPS and PPS arrays of a record that still lacks its SPS: not complete, since the sets
    /// that arrive in band may add to them.
    #[cfg(feature = "std")]
    pub(crate) fn into_stated_arrays(self) -> Vec<isobmff::nalu_types::HevcNalArray> {
        [(HEVC_VPS_NUT, self.vps), (HEVC_PPS_NUT, self.pps)]
            .into_iter()
            .filter(|(_, sets)| !sets.is_empty())
            .map(|(kind, sets)| {
                isobmff::nalu_types::HevcNalArray::new(
                    false,
                    kind,
                    sets.into_nals().into_iter().map(HevcNalUnit::new).collect(),
                )
            })
            .collect()
    }

    /// The `hvcC` that carries every set; the first SPS decides its profile,
    /// tier, level and chroma format.
    pub(crate) fn into_config(self) -> Result<HEVCConfigurationBox> {
        let Self { vps, sps, pps } = self;
        let first_sps = sps
            .first()
            .cloned()
            .ok_or(Error::InvalidInput("no H.265 SPS"))?;
        let mut config = broadcast_bitstream::codec_config_ext::hevc_config_from_sps_pps_vps(
            vps.first().cloned(),
            first_sps,
            pps.first().cloned(),
            Vec::new(),
        )?;
        for (kind, sets) in [
            (HEVC_VPS_NUT, vps),
            (HEVC_SPS_NUT, sps),
            (HEVC_PPS_NUT, pps),
        ] {
            if let Some(array) = config
                .config
                .arrays
                .iter_mut()
                .find(|array| array.nal_unit_type == kind)
            {
                array.nalus = sets.into_nals().into_iter().map(HevcNalUnit::new).collect();
            }
        }
        Ok(config)
    }
}

/// Completes an H.265 track's configuration from an in-band access unit, as
/// [`complete_avc_config`] does for H.264: `true` when `config` holds a VPS, an
/// SPS and a PPS, taken from the session description or from `sample` (RFC 7798
/// §7.1 lets a sender state none, some or all of them out of band). A set
/// `sample` carries replaces the stated one of its parameter-set id. Unknown dimensions
/// are read from the SPS. `true` for a track of another codec.
pub fn complete_hevc_config(config: &mut CodecConfig, sample: &Sample) -> bool {
    complete_hevc_config_from(config, sample.data.as_ref())
}

/// [`complete_avc_config`] or [`complete_hevc_config`] on the bytes of an access
/// unit, by the codec `config` names.
#[cfg(feature = "rtp")]
pub(crate) fn complete_config_from(config: &mut CodecConfig, au: &[u8]) -> bool {
    match config {
        CodecConfig::Avc { .. } => complete_avc_config_from(config, au),
        _ => complete_hevc_config_from(config, au),
    }
}

fn complete_hevc_config_from(config: &mut CodecConfig, au: &[u8]) -> bool {
    if video_config_is_complete(config) {
        return true;
    }
    let CodecConfig::Hevc {
        config: hevc,
        width,
        height,
    } = config
    else {
        return true;
    };
    let mut sets = ParameterSets::from_access_unit(NalCodec::Hevc, au);
    sets.fill_missing_from(hevc);
    if sets.vps.is_empty() || sets.pps.is_empty() {
        return false;
    }
    let dimensions = sets.sps.first().and_then(|sps| hevc_sps_dimensions(sps));
    let (Some((sps_width, sps_height)), Ok(record)) = (dimensions, sets.into_config()) else {
        return false;
    };
    *hevc = record;
    *width = sps_width;
    *height = sps_height;
    true
}

/// Whether a video track's configuration holds the parameter sets a decoder
/// needs: an SPS for H.264; a VPS, an SPS and a PPS for H.265. `true` for every
/// other codec.
#[must_use]
pub fn video_config_is_complete(config: &CodecConfig) -> bool {
    match config {
        CodecConfig::Avc { config, .. } => !config.config.sps.is_empty(),
        CodecConfig::Hevc { config, .. } => {
            [HEVC_VPS_NUT, HEVC_SPS_NUT, HEVC_PPS_NUT]
                .iter()
                .all(|&kind| {
                    config
                        .config
                        .arrays
                        .iter()
                        .any(|array| array.nal_unit_type == kind && !array.nalus.is_empty())
                })
        }
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use broadcast_bitstream::{
        AvcPictureParameterSet, AvcSequenceParameterSet, avc_access_unit_parameter_sets,
    };

    /// Verbatim H.264 High SPS NAL from a real stream (see `sps.rs` tests).
    const REAL_AVC_SPS: &[u8] = &[
        0x67, 0x64, 0x00, 0x0D, 0xAC, 0xD9, 0x41, 0x41, 0xFB, 0x01, 0x10, 0x00, 0x00, 0x03, 0x00,
        0x10, 0x00, 0x00, 0x03, 0x03, 0x20, 0xF1, 0x42, 0x99, 0x60,
    ];

    /// Concatenate NAL units into the 4-byte big-endian length-prefixed form
    /// an access unit uses in `mdat`.
    fn length_prefixed_au(nals: &[&[u8]]) -> Vec<u8> {
        let mut au = Vec::new();
        for nal in nals {
            au.extend_from_slice(&(nal.len() as u32).to_be_bytes());
            au.extend_from_slice(nal);
        }
        au
    }

    #[test]
    fn avc_access_unit_scan_reports_the_sps_dimensions_and_parameter_sets() {
        let pps = [0x68u8, 0xCE, 0x3C, 0x80];
        let sei = [0x06u8, 0x05, 0x01, 0xAA, 0x80];
        let idr = [0x65u8, 0x88];
        let au = length_prefixed_au(&[&sei, REAL_AVC_SPS, &pps, &idr]);

        assert_eq!(
            avc_access_unit_dimensions(&au),
            Some((320, 240)),
            "the in-band SPS's real geometry"
        );
        assert_eq!(
            avc_access_unit_dimensions(&au),
            avc_sps_dimensions(REAL_AVC_SPS)
        );

        let (sps, pps_out) = avc_access_unit_parameter_sets(&au);
        assert_eq!(
            sps,
            alloc::vec![AvcSequenceParameterSet::new(REAL_AVC_SPS.to_vec())]
        );
        assert_eq!(
            pps_out,
            alloc::vec![AvcPictureParameterSet::new(pps.to_vec())]
        );
    }

    #[test]
    fn avc_access_unit_without_an_sps_has_no_dimensions() {
        let pps = [0x68u8, 0xCE, 0x3C, 0x80];
        let idr = [0x65u8, 0x88];
        let au = length_prefixed_au(&[&pps, &idr]);
        assert_eq!(avc_access_unit_dimensions(&au), None);
        let (sps, pps_out) = avc_access_unit_parameter_sets(&au);
        assert!(sps.is_empty());
        assert_eq!(
            pps_out,
            alloc::vec![AvcPictureParameterSet::new(pps.to_vec())]
        );
    }

    #[test]
    fn malformed_avc_access_unit_yields_none_and_no_parameter_sets() {
        // Declares a 99-byte NAL in a 5-byte buffer.
        let malformed = [0x00u8, 0x00, 0x00, 0x63, 0x67];
        assert_eq!(avc_access_unit_dimensions(&malformed), None);
        let (sps, pps) = avc_access_unit_parameter_sets(&malformed);
        assert!(sps.is_empty());
        assert!(pps.is_empty());
    }

    /// The record [`complete_avc_config`] starts from on an RTP track whose
    /// SDP carried no parameter sets: `avcC` with nothing in it.
    fn placeholder_avc(width: u16, height: u16) -> CodecConfig {
        CodecConfig::Avc {
            config: isobmff::AVCConfigurationBox::new(isobmff::AVCDecoderConfigurationRecord {
                configuration_version: 1,
                profile_indication: 0,
                profile_compatibility: 0,
                level_indication: 0,
                length_size_minus_one: 3,
                sps: Vec::new(),
                pps: Vec::new(),
                chroma_format: None,
                bit_depth_luma_minus8: None,
                bit_depth_chroma_minus8: None,
                sps_ext: Vec::new(),
            }),
            width,
            height,
        }
    }

    fn avc_sps_of(config: &CodecConfig) -> &[isobmff::AvcSps] {
        match config {
            CodecConfig::Avc { config, .. } => &config.config.sps,
            other => panic!("an AVC config, got {other:?}"),
        }
    }

    #[test]
    fn complete_avc_config_installs_a_real_record_from_an_in_band_pair() {
        let pps = [0x68u8, 0xCE, 0x3C, 0x80];
        let idr = [0x65u8, 0x88];
        let au = length_prefixed_au(&[REAL_AVC_SPS, &pps, &idr]);
        let sample = Sample::new(au, Some(0), Some(0), None, true).expect("valid timing");
        let mut config = placeholder_avc(0, 0);

        assert!(complete_avc_config(&mut config, &sample));
        assert_eq!(avc_sps_of(&config).len(), 1);
        assert_eq!(avc_sps_of(&config)[0].get(), REAL_AVC_SPS);
        match &config {
            CodecConfig::Avc {
                config,
                width,
                height,
            } => {
                assert_eq!(config.config.pps.len(), 1);
                assert_eq!(config.config.pps[0].get(), pps);
                assert_eq!((*width, *height), (0, 0), "the caller's geometry is kept");
            }
            other => panic!("an AVC config, got {other:?}"),
        }
    }

    #[test]
    fn complete_avc_config_completes_an_empty_record_to_the_out_of_band_one() {
        let out_of_band = out_of_band_record(&test_fixtures::read("hls/cmaf-fmp4/init.mp4"));
        assert!(!out_of_band.sps.is_empty(), "the fixture names its SPS");
        let media = crate::collect::media_from_mp4(
            &init_and_segment(
                &test_fixtures::read("hls/cmaf-fmp4/init.mp4"),
                &test_fixtures::read("hls/cmaf-fmp4/index0.m4s"),
            ),
            crate::collect::CollectMode::Seekable,
        )
        .expect("the fragment parses");
        let track = media
            .tracks
            .iter()
            .find(|t| matches!(t.spec.config, CodecConfig::Avc { .. }))
            .expect("an AVC fragment");
        let keyframe = track
            .samples
            .iter()
            .find(|s| s.flags.is_sync)
            .expect("a keyframe carrying the in-band parameter sets")
            .clone();

        let mut config = placeholder_avc(0, 0);
        assert!(complete_avc_config(&mut config, &keyframe));
        let CodecConfig::Avc {
            config: completed, ..
        } = &config
        else {
            panic!("an AVC config");
        };
        assert_eq!(completed.config.sps, out_of_band.sps);
        assert_eq!(completed.config.pps, out_of_band.pps);
        assert_eq!(
            completed.config.profile_indication,
            out_of_band.profile_indication
        );
        assert_eq!(
            completed.config.level_indication,
            out_of_band.level_indication
        );
        assert_eq!(
            avc_sps_dimensions(completed.config.sps[0].get()),
            avc_sps_dimensions(out_of_band.sps[0].get()),
        );
    }

    /// The `avcC` a real fMP4 init segment carries out of band (ISO/IEC
    /// 14496-15:2017 §5.3.3.1), for the single AVC track it describes.
    fn out_of_band_record(init: &[u8]) -> isobmff::AVCDecoderConfigurationRecord {
        let media = crate::collect::media_from_mp4(init, crate::collect::CollectMode::Seekable)
            .expect("the init segment parses");
        let track = media
            .tracks
            .iter()
            .find(|t| matches!(t.spec.config, CodecConfig::Avc { .. }))
            .expect("an AVC track");
        match &track.spec.config {
            CodecConfig::Avc { config, .. } => config.config.clone(),
            other => panic!("an AVC track, got {other:?}"),
        }
    }

    /// The init segment followed by one media segment, as a single fMP4 image.
    fn init_and_segment(init: &[u8], segment: &[u8]) -> Vec<u8> {
        let mut image = init.to_vec();
        image.extend_from_slice(segment);
        image
    }

    #[test]
    fn complete_avc_config_refuses_a_pair_that_cannot_build_a_record() {
        let pps = [0x68u8, 0xCE, 0x3C, 0x80];
        // A conforming SPS header with no profile/level bytes behind it.
        let stunted_sps = [0x67u8];
        let au = length_prefixed_au(&[&stunted_sps, &pps]);
        let sample = Sample::new(au, Some(0), Some(0), None, true).expect("valid timing");
        let mut config = placeholder_avc(640, 360);

        assert!(!complete_avc_config(&mut config, &sample));
        assert!(
            avc_sps_of(&config).is_empty(),
            "the placeholder is untouched"
        );
        match &config {
            CodecConfig::Avc { width, height, .. } => assert_eq!((*width, *height), (640, 360)),
            other => panic!("an AVC config, got {other:?}"),
        }
    }

    use test_fixtures::bits::BitWriter;

    fn hevc_vps(id: u64, tail: u8) -> Vec<u8> {
        let mut s = BitWriter::new();
        s.u(4, id).u(12, 0xFFF).bit(true);
        let mut nal = alloc::vec![0x40u8, 0x01];
        nal.extend_from_slice(&s.trailing());
        nal.push(tail);
        nal
    }

    /// An SPS NAL that carries its profile/tier/level and ids but is no
    /// complete SPS: only its id is read when sets are collected.
    fn hevc_sps(id: u64, tail: u8) -> Vec<u8> {
        let mut s = BitWriter::new();
        s.u(4, 0).u(3, 0).bit(true);
        s.u(2, 0).bit(false).u(5, 1).u(32, 0).u(48, 0).u(8, 93);
        s.ue(id).bit(true);
        let mut nal = alloc::vec![0x42u8, 0x01];
        nal.extend_from_slice(&s.trailing());
        nal.push(tail);
        nal
    }

    fn hevc_pps(id: u64, tail: u8) -> Vec<u8> {
        let mut s = BitWriter::new();
        s.ue(id).ue(0).bit(true);
        let mut nal = alloc::vec![0x44u8, 0x01];
        nal.extend_from_slice(&s.trailing());
        nal.push(tail);
        nal
    }

    #[test]
    fn hevc_sets_are_kept_one_per_id_whatever_the_access_unit_carries() {
        let mut nals = Vec::new();
        for round in 0..40u8 {
            for id in 0..=63u64 {
                if id <= 15 {
                    nals.push(hevc_vps(id, round));
                    nals.push(hevc_sps(id, round));
                }
                nals.push(hevc_pps(id, round));
            }
        }
        let sets = ParameterSets::from_access_unit(
            NalCodec::Hevc,
            &length_prefixed_au(&nals.iter().map(Vec::as_slice).collect::<Vec<_>>()),
        );
        assert_eq!(sets.vps.kept.len(), 16);
        assert_eq!(sets.sps.kept.len(), 16);
        assert_eq!(sets.pps.kept.len(), 64);
        assert!(
            sets.pps.kept.iter().all(|(_, nal)| nal.last() == Some(&39)),
            "the latest set of an id wins"
        );
    }

    #[test]
    fn hevc_sets_that_do_not_decode_or_are_out_of_range_are_not_kept() {
        let five_bytes: Vec<Vec<u8>> = (0..=255u8)
            .map(|n| alloc::vec![0x42, 0x01, 0x01, 0x60, n])
            .collect();
        let mut nals = five_bytes;
        nals.push(hevc_pps(64, 0));
        nals.push(hevc_sps(16, 0));
        nals.push(alloc::vec![0x42]);
        let sets = ParameterSets::from_access_unit(
            NalCodec::Hevc,
            &length_prefixed_au(&nals.iter().map(Vec::as_slice).collect::<Vec<_>>()),
        );
        assert!(sets.vps.is_empty() && sets.sps.is_empty() && sets.pps.is_empty());
    }

    #[test]
    fn hevc_sets_of_distinct_ids_are_all_kept_in_stream_order() {
        let nals = [
            hevc_pps(5, 0),
            hevc_pps(2, 0),
            hevc_pps(5, 1),
            hevc_pps(63, 0),
        ];
        let sets = ParameterSets::from_access_unit(
            NalCodec::Hevc,
            &length_prefixed_au(&nals.iter().map(Vec::as_slice).collect::<Vec<_>>()),
        );
        let kept: Vec<(u8, u8)> = sets
            .pps
            .kept
            .iter()
            .map(|(id, nal)| (*id, *nal.last().expect("tail")))
            .collect();
        assert_eq!(kept, [(5, 1), (2, 0), (63, 0)]);
    }

    /// SPS 0 and PPS 0 and 1, the latter with SPS 0; an IDR slice of each PPS.
    #[cfg(feature = "rtp")]
    const PPS_0: &[u8] = &[0x68, 0xEE, 0x3C, 0x80];
    #[cfg(feature = "rtp")]
    const PPS_1: &[u8] = &[0x68, 0x5B, 0x8F, 0x20];
    #[cfg(feature = "rtp")]
    const PPS_0_OF_SPS_1: &[u8] = &[0x68, 0xA7, 0x8F, 0x20];
    #[cfg(feature = "rtp")]
    const IDR_OF_PPS_0: &[u8] = &[0x65, 0x88, 0x84];
    #[cfg(feature = "rtp")]
    const IDR_OF_PPS_1: &[u8] = &[0x65, 0x88, 0x44];

    #[cfg(feature = "rtp")]
    #[test]
    fn a_consumer_starts_only_where_it_has_every_set_the_slices_name() {
        assert_eq!(broadcast_bitstream::avc_sps_id(REAL_AVC_SPS), Some(0));
        assert_eq!(broadcast_bitstream::avc_pps_ids(PPS_0), Some((0, 0)));
        assert_eq!(broadcast_bitstream::avc_pps_ids(PPS_1), Some((1, 0)));
        assert_eq!(
            broadcast_bitstream::avc_pps_ids(PPS_0_OF_SPS_1),
            Some((0, 1))
        );
        let slice_pps = broadcast_bitstream::avc_slice_pps_id;
        assert_eq!(slice_pps(IDR_OF_PPS_0), Some(0));
        assert_eq!(slice_pps(IDR_OF_PPS_1), Some(1));

        let config = CodecConfig::Avc {
            config: broadcast_bitstream::avc_config_from_sps_pps(
                alloc::vec![AvcSequenceParameterSet::new(REAL_AVC_SPS.to_vec()).into()],
                alloc::vec![AvcPictureParameterSet::new(PPS_0.to_vec()).into()],
            )
            .expect("record"),
            width: 0,
            height: 0,
        };
        let mut sets = TrackParameterSets::default();
        sets.configure(&config);
        let starts = |sets: &TrackParameterSets, nals: &[&[u8]]| {
            sets.can_start_at(&config, &length_prefixed_au(nals))
        };
        assert!(starts(&sets, &[IDR_OF_PPS_0]));
        assert!(!starts(&sets, &[IDR_OF_PPS_1]), "never stated");
        assert!(!starts(&sets, &[IDR_OF_PPS_0, IDR_OF_PPS_1]), "one of two");
        assert!(starts(&sets, &[PPS_1, IDR_OF_PPS_1]), "brought along");
        assert!(!starts(&sets, &[PPS_0_OF_SPS_1, IDR_OF_PPS_0]), "no SPS 1");
        assert!(!starts(&sets, &[&[0x61, 0x88, 0x84]]), "not an IDR picture");

        // In force, but not in the configuration a consumer starts from.
        sets.delivered(&config, &length_prefixed_au(&[PPS_1, IDR_OF_PPS_1]));
        assert!(!starts(&sets, &[IDR_OF_PPS_1]));
        assert!(starts(&sets, &[IDR_OF_PPS_0]));
        sets.delivered(&config, &length_prefixed_au(&[PPS_0_OF_SPS_1]));
        assert!(!starts(&sets, &[IDR_OF_PPS_0]), "PPS 0 was replaced");
        sets.delivered(&config, &length_prefixed_au(&[PPS_0]));
        assert!(starts(&sets, &[IDR_OF_PPS_0]), "and put back");
    }
}
