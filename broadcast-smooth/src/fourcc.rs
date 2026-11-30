//! The codec FourCCs a Smooth `QualityLevel` names (MS-SSTR §2.2.2.5).

/// A `QualityLevel@FourCC` value this workspace recognises.
///
/// MS-SSTR §2.2.2.5 names `H264` (also spelled `AVC1`) for video and `AACL` /
/// `AACH` for AAC-LC / HE-AAC audio, and allows a vendor extension registered
/// with MPEG4-RA, which is where the text codes `stpp` (TTML/IMSC) and `wvtt`
/// (WebVTT) come from. The HEVC spellings are the ones encoders use in
/// practice. A FourCC is matched case-insensitively on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum FourCc {
    /// `H264`: H.264/AVC video, the primary spelling.
    H264,
    /// `AVC1`: H.264/AVC video as some encoders spell it.
    Avc1,
    /// `AACL`: AAC-LC audio.
    Aacl,
    /// `AACH`: HE-AAC audio.
    Aach,
    /// `stpp`: a TTML/IMSC text track (ISO/IEC 14496-30 sample entry code).
    Stpp,
    /// `wvtt`: a WebVTT text track (ISO/IEC 14496-30 sample entry code).
    Wvtt,
    /// `H265`: HEVC video, the primary spelling.
    H265,
    /// `HEVC`: HEVC video.
    Hevc,
    /// `HVC1`: HEVC video, parameter sets in the sample entry.
    Hvc1,
    /// `HEV1`: HEVC video, parameter sets in the stream.
    Hev1,
}

impl FourCc {
    /// The wire token.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::H264 => "H264",
            Self::Avc1 => "AVC1",
            Self::Aacl => "AACL",
            Self::Aach => "AACH",
            Self::Stpp => "stpp",
            Self::Wvtt => "wvtt",
            Self::H265 => "H265",
            Self::Hevc => "HEVC",
            Self::Hvc1 => "HVC1",
            Self::Hev1 => "HEV1",
        }
    }

    /// The FourCC a wire value names, case-insensitively, or `None` for one
    /// this workspace does not recognise.
    #[must_use]
    pub fn parse(wire: &str) -> Option<Self> {
        const ALL: [FourCc; 10] = [
            FourCc::H264,
            FourCc::Avc1,
            FourCc::Aacl,
            FourCc::Aach,
            FourCc::Stpp,
            FourCc::Wvtt,
            FourCc::H265,
            FourCc::Hevc,
            FourCc::Hvc1,
            FourCc::Hev1,
        ];
        ALL.into_iter()
            .find(|four_cc| four_cc.name().eq_ignore_ascii_case(wire))
    }

    /// Whether `wire` names this FourCC, case-insensitively.
    #[must_use]
    pub fn matches(&self, wire: &str) -> bool {
        self.name().eq_ignore_ascii_case(wire)
    }

    /// The primary spelling of this FourCC's codec: [`H264`](Self::H264) for
    /// `AVC1`, [`H265`](Self::H265) for the other HEVC spellings, and the
    /// FourCC itself for the rest.
    #[must_use]
    pub fn canonical(self) -> Self {
        match self {
            Self::Avc1 => Self::H264,
            Self::Hevc | Self::Hvc1 | Self::Hev1 => Self::H265,
            other => other,
        }
    }
}

broadcast_core::impl_spec_display!(FourCc);
