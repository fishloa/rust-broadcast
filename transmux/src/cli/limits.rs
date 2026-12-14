use super::*;

pub(crate) const PROFILE: broadcast_core::Profile = broadcast_core::Profile::Headend;

/// The hostile-input caps this binary reads MP4 and HEIF under.
pub(crate) fn isobmff_limits() -> isobmff::Limits {
    isobmff::Limits::for_profile(PROFILE)
}

/// What every segmenter the CLI builds may hold un-cut per track.
pub(crate) fn pending_limits() -> PendingLimits {
    PendingLimits::for_profile(PROFILE)
}

/// The PCR fill and audio catch-up of the TS and TS-HLS outputs.
pub(crate) fn ts_hls_timings() -> crate::TsHlsTimings {
    crate::TsHlsTimings::for_profile(PROFILE)
}

/// What the decode-order interleave holds before it releases out of order.
pub(crate) fn interleave_limits() -> InterleaveLimits {
    InterleaveLimits::for_profile(PROFILE)
}

/// The bounds the CLI's FLV demuxer runs under.
pub(crate) fn flv_limits() -> crate::FlvDemuxLimits {
    crate::FlvDemuxLimits::for_profile(PROFILE)
}

/// The CLI's Transport Stream bounds.
pub(crate) fn ts_demux_limits() -> TsDemuxLimits {
    TsDemuxLimits::for_profile(PROFILE)
}

/// The CLI's Program Stream bounds.
pub(crate) fn ps_demux_limits() -> PsDemuxLimits {
    PsDemuxLimits::for_profile(PROFILE)
}
